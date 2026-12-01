//! What `probe` and `Client::connect` say when there is no hub to use: none
//! of the name, another major version, a registry too small or corrupt, and a
//! client name the protocol cannot hold. Each is an error that says which,
//! and none panics.
//!
//! The registries here are made by hand, with no hub behind them.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use mare_client::{Client, ClientConfig, ConnectError, probe};
use mare_protocol::registry::{
    RegistryHeader, RegistryLayout, RegistryView, hub_state, slot_state,
};
use mare_protocol::segment::{MAX_FRAMES, NAME_CAPACITY};
use mare_protocol::{LayoutError, VERSION_MAJOR, VERSION_MINOR};
use mare_sys::{HubName, SharedMemory, current_pid};

/// Slots in a healthy registry here.
const SLOTS: u32 = 4;

/// A hub name no other test, and no other run, uses at the same time.
fn unique_hub() -> HubName {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    HubName::new(&format!("e{:x}-{n}", current_pid() & 0xF_FFFF)).unwrap()
}

/// A registry under a hub's name, written by the test.
struct Fake {
    hub: HubName,
    memory: SharedMemory,
}

impl Fake {
    /// `bytes` of zeros: what a hub's registry is the moment it is made.
    fn empty(bytes: usize) -> Self {
        let hub = unique_hub();
        let memory = SharedMemory::create(&hub.registry(), bytes).unwrap();
        Self { hub, memory }
    }

    /// The registry of a running hub, as far as a client can tell: this
    /// process stands for the hub.
    fn running() -> Self {
        let fake = Self::empty(layout().size() as usize);
        fake.write(&header());
        fake.set_state(hub_state::RUNNING);
        fake
    }

    /// A running hub's registry with its header changed by `change`.
    fn running_with(change: impl FnOnce(&mut RegistryHeader)) -> Self {
        let fake = Self::running();
        let mut changed = header();
        change(&mut changed);
        fake.write(&changed);
        fake
    }

    /// Bytes a client maps of this registry, which is what it makes of it: a
    /// system that rounds a segment up to a page (macOS, Windows) shows a
    /// client more than the creator asked for, and the creator's own mapping
    /// does not say so.
    fn mapped_by_clients(&self) -> u64 {
        SharedMemory::open(&self.hub.registry()).unwrap().len() as u64
    }

    fn write(&self, header: &RegistryHeader) {
        assert!(self.memory.len() >= size_of::<RegistryHeader>());
        // SAFETY: the mapping starts on a page and holds the header; nothing
        // reads it while the test writes.
        unsafe {
            self.memory
                .base()
                .cast::<RegistryHeader>()
                .write_volatile(*header);
        }
    }

    fn set_state(&self, state: u32) {
        assert!(self.memory.len() as u64 >= RegistryLayout::SLOTS_OFFSET);
        // SAFETY: the control block is mapped, as just checked.
        unsafe { RegistryView::control_at(self.memory.base()) }
            .hub_state
            .store(state, Ordering::Release);
    }

    /// The state of each slot of a registry laid out as [`layout`].
    fn slot_states(&self) -> Vec<u32> {
        // SAFETY: the mapping lives in `self`.
        let view = unsafe {
            RegistryView::from_raw(self.memory.base(), self.memory.len() as u64, layout())
        }
        .unwrap();
        (0..SLOTS)
            .map(|i| view.slot(i).unwrap().state.load(Ordering::Acquire))
            .collect()
    }
}

fn layout() -> RegistryLayout {
    RegistryLayout::new(SLOTS).unwrap()
}

fn header() -> RegistryHeader {
    layout().header(48_000, 64, 128, current_pid())
}

/// A client that gives up on an unanswered request at once.
fn impatient(name: &str) -> ClientConfig {
    ClientConfig {
        connect_timeout: Duration::from_millis(1),
        ..ClientConfig::new(name, 2, 2)
    }
}

/// The errors of both ways in, which must refuse `hub`.
fn refusals(hub: &HubName) -> [ConnectError; 2] {
    let probed = probe(hub).expect_err("probe accepted it");
    let connected = Client::connect(hub, &impatient("refused")).expect_err("connect accepted it");
    [probed, connected]
}

/// Both ways in refuse `fake`'s registry as `expected`, and say why.
fn assert_bad_registry(fake: &Fake, expected: LayoutError) {
    for error in refusals(&fake.hub) {
        let ConnectError::BadRegistry(found) = &error else {
            panic!("expected a bad registry ({expected:?}), got {error:?}");
        };
        assert_eq!(*found, expected);
        assert_eq!(
            error.to_string(),
            format!("the hub's registry is not understood: {expected}")
        );
    }
}

fn assert_no_hub(hub: &HubName) {
    for error in refusals(hub) {
        assert!(
            matches!(&error, ConnectError::NoHub(e) if e.kind() == std::io::ErrorKind::NotFound),
            "{error:?}"
        );
        let said = error.to_string();
        assert!(
            said.starts_with("no hub of that name is running: "),
            "{said}"
        );
    }
}

fn assert_not_running(hub: &HubName) {
    for error in refusals(hub) {
        assert!(matches!(error, ConnectError::HubNotRunning), "{error:?}");
        assert_eq!(error.to_string(), "the hub is not running");
    }
}

/// The registries the other tests break are good ones before they do: `probe`
/// reads this one, and a client gets as far as asking a hub that never
/// answers.
#[test]
fn the_registry_the_tests_start_from_is_accepted() {
    let fake = Fake::running();
    let info = probe(&fake.hub).unwrap();
    assert_eq!(
        (info.sample_rate, info.period_frames, info.max_frames),
        (48_000, 64, 128)
    );
    // A later minor version is read the same way.
    let later = Fake::running_with(|h| h.version_minor = VERSION_MINOR + 1);
    assert_eq!(probe(&later.hub).unwrap(), info);

    let error = Client::connect(&fake.hub, &impatient("nobody")).unwrap_err();
    if cfg!(windows) {
        // There the hub's wake event must exist too, and none does.
        assert!(matches!(error, ConnectError::Io(_)), "{error:?}");
    } else {
        assert!(matches!(error, ConnectError::Timeout), "{error:?}");
    }
}

#[test]
fn a_missing_hub_is_reported() {
    assert_no_hub(&unique_hub());
}

/// A hub that ended without cleaning up (killed, say) leaves its registry
/// where names outlive their users, still saying it runs.
#[test]
fn a_registry_left_by_a_hub_that_ended_is_no_hub() {
    // The test binary itself, asked only to list its tests, exits at once.
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--list")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    child.wait().unwrap();
    let pid = child.id();
    let fake = Fake::running_with(|h| h.hub_pid = pid);
    assert_no_hub(&fake.hub);
    assert!(
        probe(&fake.hub)
            .unwrap_err()
            .to_string()
            .contains(&format!("process {pid}")),
    );
    assert_eq!(fake.slot_states(), [slot_state::FREE; SLOTS as usize]);
    // Held to here: on Windows the ended process can still be opened.
    drop(child);
}

#[test]
fn a_hub_that_is_starting_or_stopped_is_not_running() {
    // Just made: all zeros.
    assert_not_running(&Fake::empty(layout().size() as usize).hub);
    let stopped = Fake::running();
    stopped.set_state(hub_state::STOPPED);
    assert_not_running(&stopped.hub);
}

#[test]
fn another_major_version_is_refused_by_name() {
    let other = VERSION_MAJOR + 1;
    let fake = Fake::running_with(|h| h.version_major = other);
    // Whatever it keeps where this version keeps the hub's state.
    for state in [
        hub_state::RUNNING,
        hub_state::STARTING,
        hub_state::STOPPED,
        0xDEAD_BEEF,
    ] {
        fake.set_state(state);
        assert_bad_registry(&fake, LayoutError::VersionMismatch { found: other });
    }
    let said = probe(&fake.hub).unwrap_err().to_string();
    assert!(said.contains("major version 1, expected 0"), "{said}");
}

#[test]
fn a_registry_too_small_is_refused() {
    // Too small for the header and the control block.
    for bytes in [1, 64, RegistryLayout::SLOTS_OFFSET as usize - 1] {
        let fake = Fake::empty(bytes);
        let mapped = fake.mapped_by_clients();
        if mapped < RegistryLayout::SLOTS_OFFSET {
            assert_bad_registry(
                &fake,
                LayoutError::Truncated {
                    needed: RegistryLayout::SLOTS_OFFSET,
                    available: mapped,
                },
            );
        } else {
            // This system rounds a segment up to a page, whose zeros read as
            // a hub that is starting.
            assert_not_running(&fake.hub);
        }
    }
    // Large enough for those, but not for the slots the header counts (more
    // than any system's page holds).
    let all = RegistryLayout::new(1024).unwrap();
    let fake = Fake::empty(4096);
    fake.write(&all.header(48_000, 64, 128, current_pid()));
    fake.set_state(hub_state::RUNNING);
    assert_bad_registry(
        &fake,
        LayoutError::Truncated {
            needed: all.size(),
            available: fake.mapped_by_clients(),
        },
    );
}

/// A change to a good header.
type Damage = fn(&mut RegistryHeader);

#[test]
fn a_corrupt_registry_is_refused_naming_what_is_wrong() {
    let mismatch = |field| LayoutError::Mismatch { field };
    let cases: [(Damage, LayoutError); 13] = [
        (|h| h.magic = *b"NOTMARE\0", LayoutError::BadMagic),
        (|h| h.header_size = 63, mismatch("header_size")),
        (|h| h.segment_size += 1, mismatch("segment_size")),
        (|h| h.control_offset = u64::MAX, mismatch("control_offset")),
        (|h| h.slots_offset = 0, mismatch("slots_offset")),
        (|h| h.slot_count = 0, LayoutError::SlotCount),
        (|h| h.slot_count = u32::MAX, LayoutError::SlotCount),
        (|h| h.slot_size = 0, mismatch("slot_size")),
        (|h| h.sample_rate = 0, mismatch("sample_rate")),
        (|h| h.period_frames = 0, mismatch("period_frames")),
        (
            |h| h.period_frames = h.max_frames + 1,
            mismatch("max_frames"),
        ),
        (|h| h.max_frames = MAX_FRAMES + 1, mismatch("max_frames")),
        (|h| h.hub_pid = 0, mismatch("hub_pid")),
    ];
    for (damage, expected) in cases {
        assert_bad_registry(&Fake::running_with(damage), expected);
    }
    // A state no hub writes, over a header that is otherwise good.
    let fake = Fake::running();
    fake.set_state(3);
    assert_bad_registry(&fake, mismatch("hub_state"));
    // And over bytes that are nothing of MARÉ's.
    let garbage = Fake::empty(4096);
    // SAFETY: the mapping holds at least 4096 bytes, and nothing reads them
    // while they are written.
    unsafe { garbage.memory.base().as_ptr().write_bytes(0xA5, 4096) };
    assert_bad_registry(&garbage, LayoutError::BadMagic);
}

/// Every byte of the header and the control block, set to values that sit at
/// edges: whatever `probe` and `connect` make of it, they return.
#[test]
fn no_damaged_byte_makes_a_client_panic() {
    let fake = Fake::running();
    let size = layout().size() as usize;
    // SAFETY: the mapping holds the whole layout; nothing else touches it
    // while it is copied.
    let good = unsafe { std::slice::from_raw_parts(fake.memory.base().as_ptr(), size) }.to_vec();
    let mut refused = 0;
    for at in 0..RegistryLayout::SLOTS_OFFSET as usize {
        for value in [0x00, 0x01, 0x7F, 0x80, 0xFF] {
            // SAFETY: as above; no client is connected between rounds.
            unsafe {
                let base = fake.memory.base().as_ptr();
                std::ptr::copy_nonoverlapping(good.as_ptr(), base, size);
                base.add(at).write(value);
            }
            refused += usize::from(probe(&fake.hub).is_err());
            // Nobody answers, so no connection can succeed.
            assert!(
                Client::connect(&fake.hub, &impatient("damaged")).is_err(),
                "byte {at} set to {value:#04x}"
            );
        }
    }
    assert!(refused > 100, "only {refused} damaged registries refused");
}

#[test]
fn a_client_name_too_long_is_refused_before_a_slot_is_taken() {
    let fake = Fake::running();
    // One byte too long; and 33 letters of two bytes each.
    for name in ["n".repeat(NAME_CAPACITY + 1), "é".repeat(33)] {
        let error = Client::connect(&fake.hub, &impatient(&name)).unwrap_err();
        assert!(
            matches!(error, ConnectError::Config(LayoutError::NameTooLong)),
            "{error:?}"
        );
        assert_eq!(
            error.to_string(),
            "invalid client configuration: client name longer than 64 bytes"
        );
        assert_eq!(fake.slot_states(), [slot_state::FREE; SLOTS as usize]);
    }
    // The longest name, and none, are names.
    for name in ["é".repeat(NAME_CAPACITY / 2), String::new()] {
        let error = Client::connect(&fake.hub, &impatient(&name)).unwrap_err();
        assert!(!matches!(error, ConnectError::Config(_)), "{error:?}");
    }
}

/// A hub's name is checked when it is made, so neither `probe` nor `connect`
/// can be handed a bad one.
#[test]
fn a_bad_hub_name_is_refused_when_it_is_made() {
    for bad in ["", "Main", "a.b", "../main", "a\0b", "abcdefghijk", "ação"] {
        let error = HubName::new(bad).expect_err(bad);
        assert_eq!(
            error.to_string(),
            "a hub name is 1 to 10 of a-z, 0-9 and '-'"
        );
    }
}

/// Registries `mare-sys` cannot make: where names are POSIX shared memory.
#[cfg(unix)]
mod posix {
    use super::*;
    use std::ffi::CString;

    /// A segment under a hub's name, made with `mode` and `bytes` long, and
    /// removed when dropped.
    struct Raw {
        hub: HubName,
        name: CString,
    }

    impl Raw {
        fn new(mode: libc::c_uint, bytes: libc::off_t) -> Self {
            let hub = unique_hub();
            let name = CString::new(hub.registry()).unwrap();
            // SAFETY: plain calls with a NUL-terminated name; the descriptor
            // is the one just opened, and is closed.
            unsafe {
                let flags = libc::O_CREAT | libc::O_EXCL | libc::O_RDWR;
                let fd = libc::shm_open(name.as_ptr(), flags, mode);
                assert!(fd >= 0, "{}", std::io::Error::last_os_error());
                if bytes > 0 {
                    assert_eq!(libc::ftruncate(fd, bytes), 0);
                }
                libc::close(fd);
            }
            Self { hub, name }
        }
    }

    impl Drop for Raw {
        fn drop(&mut self) {
            // SAFETY: plain call with a NUL-terminated name.
            unsafe { libc::shm_unlink(self.name.as_ptr()) };
        }
    }

    /// A name with no bytes behind it yet, as a hub leaves it if it dies as
    /// it starts.
    #[test]
    fn a_registry_of_no_bytes_is_too_small() {
        let raw = Raw::new(0o600, 0);
        for error in refusals(&raw.hub) {
            assert!(
                matches!(
                    error,
                    ConnectError::BadRegistry(LayoutError::Truncated {
                        needed: RegistryLayout::SLOTS_OFFSET,
                        available: 0,
                    })
                ),
                "{error:?}"
            );
        }
    }

    /// A registry this user may not open is not reported as a missing hub.
    #[test]
    fn a_registry_that_may_not_be_opened_is_the_systems_refusal() {
        let raw = Raw::new(0, 4096);
        if SharedMemory::open(&raw.hub.registry()).is_ok() {
            eprintln!("skipped: this user opens a segment whatever its mode (root?)");
            return;
        }
        for error in refusals(&raw.hub) {
            assert!(
                matches!(&error, ConnectError::Io(e) if e.kind() == std::io::ErrorKind::PermissionDenied),
                "{error:?}"
            );
            let said = error.to_string();
            assert!(said.starts_with("the operating system refused: "), "{said}");
        }
    }
}
