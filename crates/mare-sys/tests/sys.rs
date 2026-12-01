//! Shared memory, doorbells and process watches, on the system the tests run
//! on.

use std::io;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use mare_sys::{Doorbell, HubName, ProcessWatch, SharedMemory, WaitKind, Waiter, current_pid};

/// A hub name no other test, and no other run, uses at the same time.
fn unique_hub() -> HubName {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    HubName::new(&format!("s{:x}-{n}", current_pid() & 0xF_FFFF)).unwrap()
}

#[test]
fn both_mappings_see_the_same_bytes() {
    let name = unique_hub().registry();
    let a = SharedMemory::create(&name, 4096).unwrap();
    let b = SharedMemory::open(&name).unwrap();
    assert!(a.len() >= 4096 && b.len() >= 4096);
    assert_eq!(a.base().as_ptr() as usize % 64, 0);
    // SAFETY: both mappings are 4096 bytes or more and live to the end.
    unsafe {
        assert_eq!(*b.base().as_ptr().add(100), 0, "zero-filled");
        a.base().as_ptr().add(100).write(42);
        assert_eq!(*b.base().as_ptr().add(100), 42);
        b.base().as_ptr().add(4095).write(7);
        assert_eq!(*a.base().as_ptr().add(4095), 7);
    }
}

#[test]
fn only_the_creating_user_may_open_a_segment() {
    let name = unique_hub().registry();
    let created = SharedMemory::create(&name, 64).unwrap();
    assert!(created.is_private_to_user().unwrap());
    // The same user opens it, as a client of the same user does.
    let opened = SharedMemory::open(&name).unwrap();
    assert!(opened.is_private_to_user().unwrap());
}

/// A mapping made without MARÉ, with the default access list of this
/// process's token (which also lets in SYSTEM and administrators), is seen
/// as not private: the check really reads the access list.
#[cfg(windows)]
#[test]
fn a_segment_with_the_default_access_list_is_not_private() {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Memory::{CreateFileMappingW, PAGE_READWRITE};
    let name = unique_hub().registry();
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: plain call with a NUL-terminated name; the handle is closed
    // below.
    let raw = unsafe {
        CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            std::ptr::null(),
            PAGE_READWRITE,
            0,
            64,
            wide.as_ptr(),
        )
    };
    assert!(!raw.is_null());
    let opened = SharedMemory::open(&name).unwrap();
    assert!(!opened.is_private_to_user().unwrap());
    drop(opened);
    // SAFETY: the handle came from CreateFileMappingW above.
    unsafe { CloseHandle(raw) };
}

#[test]
fn a_name_is_created_once_and_must_exist_to_open() {
    let name = unique_hub().registry();
    let first = SharedMemory::create(&name, 64).unwrap();
    let again = SharedMemory::create(&name, 64).unwrap_err();
    assert_eq!(again.kind(), io::ErrorKind::AlreadyExists);
    drop(first);
    let missing = unique_hub().registry();
    assert!(SharedMemory::open(&missing).is_err());
}

#[test]
fn an_unlinked_name_cannot_be_opened_but_the_mapping_stays() {
    let name = unique_hub().registry();
    let memory = SharedMemory::create(&name, 64).unwrap();
    SharedMemory::unlink(&name).unwrap();
    if cfg!(not(windows)) {
        assert!(SharedMemory::open(&name).is_err());
    }
    // SAFETY: the mapping is still there.
    unsafe { memory.base().as_ptr().write(1) };
}

/// A doorbell's counter in its own shared memory, and both ends of it.
fn doorbell_pair() -> (SharedMemory, Doorbell, Doorbell) {
    let hub = unique_hub();
    let memory = SharedMemory::create(&hub.registry(), 64).unwrap();
    let word = memory.base().cast::<AtomicU32>();
    // SAFETY: the memory outlives both doorbells in every test.
    let (owner, other) = unsafe {
        let owner = Doorbell::create(word, &hub.hub_wake()).unwrap();
        let other = Doorbell::open(NonNull::from(word.as_ref()), &hub.hub_wake()).unwrap();
        (owner, other)
    };
    (memory, owner, other)
}

#[test]
fn a_ring_from_another_thread_ends_the_wait() {
    let (_memory, owner, other) = doorbell_pair();
    let other = Arc::new(other);
    let mut waiter = Waiter::precise().unwrap();
    for _ in 0..50 {
        let seen = owner.seen();
        let ringer = Arc::clone(&other);
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_micros(200));
            ringer.ring();
        });
        assert!(owner.wait(&mut waiter, seen, Duration::from_secs(5)));
        assert_eq!(owner.seen(), seen.wrapping_add(1));
        thread.join().unwrap();
    }
}

#[test]
fn a_doorbell_says_how_it_waits() {
    let (_memory, owner, other) = doorbell_pair();
    let kind = owner.wait_kind();
    eprintln!("doorbells here wait by {kind:?}");
    assert_eq!(kind, other.wait_kind());
    // macOS 14.4 and later (CI's runner among them) have os_sync; older
    // macOS would poll, and this would fail there, saying so.
    let expected = if cfg!(windows) {
        WaitKind::Event
    } else if cfg!(target_os = "linux") {
        WaitKind::Futex
    } else if cfg!(target_os = "macos") {
        WaitKind::OsSync
    } else {
        WaitKind::Polling
    };
    assert_eq!(kind, expected);
}

#[test]
fn a_ring_before_the_wait_is_not_lost() {
    let (_memory, owner, other) = doorbell_pair();
    let mut waiter = Waiter::coarse();
    let seen = owner.seen();
    other.ring();
    let start = Instant::now();
    assert!(owner.wait(&mut waiter, seen, Duration::from_secs(5)));
    assert!(start.elapsed() < Duration::from_secs(1));
}

/// The wait the timing tests ask for: less than a millisecond, so that a
/// wait counted in whole milliseconds shows.
const ASKED: Duration = Duration::from_micros(500);

/// The soonest such a wait could end if it counted in whole milliseconds.
const WHOLE: Duration = Duration::from_millis(1);

/// How many times a test of the wait itself waits, and sleeps.
const PAIRS: usize = 1_000;

/// One wait and one sleep of the system's own, both asked to take [`ASKED`]
/// and timed back to back.
struct Pair {
    wait: Duration,
    sleep: Duration,
}

/// Times `wait` (called with the pair's number) beside the system's sleep,
/// `pairs` times, the two taking turns to go first.
fn timed_pairs(pairs: usize, mut wait: impl FnMut(usize)) -> Vec<Pair> {
    let timed = |run: &mut dyn FnMut()| {
        let start = Instant::now();
        run();
        start.elapsed()
    };
    let mut sleep = || std::thread::sleep(ASKED);
    (0..pairs)
        .map(|i| {
            if i % 2 == 0 {
                let wait = timed(&mut || wait(i));
                let sleep = timed(&mut sleep);
                Pair { wait, sleep }
            } else {
                let sleep = timed(&mut sleep);
                let wait = timed(&mut || wait(i));
                Pair { wait, sleep }
            }
        })
        .collect()
}

/// Whether the waits in `pairs` ended as promptly as this machine can end a
/// wait of that length, or in what way they did not.
///
/// How late a machine ends a timed wait (its timer's resolution, the slack it
/// allows itself, the time to schedule the thread again) depends on the
/// system and on what else it is running, so no fixed figure says it. It is
/// read here, at run time, as how late the system's own sleep ends, between
/// the waits being judged. Call that `r`:
///
/// - a precise wait ends after `ASKED + r`, as the sleep does;
/// - a wait counted in whole milliseconds ends after `WHOLE + r` at the
///   soonest, `WHOLE - ASKED` (500 µs) after the sleep, and one counted in
///   scheduler ticks later still;
/// - so a wait is on time if it ends no more than half that difference,
///   250 µs, after the sleep.
///
/// Two things fail a set of waits:
///
/// - the fastest wait late against the fastest sleep. Other programs only
///   ever delay a thread, so the fastest of each is the one they disturbed
///   least, and a wait that is late even then is late. Each one that is not
///   disturbed does come, with some probability `p` that busy machines make
///   small: with 1 000 of each, and `p` at 1 %, the chance that no wait gets
///   through while a sleep does is about `e^-10`. (Sixteen busy programs on
///   one processor made `p` about 2 %; a hundred pairs were too few there.)
///   A sleep that is later than the waits, as macOS's is on CI's runner (a
///   median of 2.5 ms against 1.1 ms for a wait asked to take 1 ms), does not
///   hide a late wait here, as it hides it from a comparison pair by pair;
/// - fewer than a quarter of the pairs with the wait on time, which finds a
///   wait that is on time now and then and late the rest. A wait as precise
///   as the sleep is delayed by other programs as often as the sleep beside
///   it, so it ends no later than that sleep in about half the pairs,
///   however loaded the machine; a quarter is many standard deviations below
///   half.
fn on_time(pairs: &[Pair]) -> Result<String, String> {
    let allowed = (WHOLE - ASKED) / 2;
    let sorted = |take: fn(&Pair) -> Duration| {
        let mut times: Vec<Duration> = pairs.iter().map(take).collect();
        times.sort();
        times
    };
    let (waits, sleeps) = (sorted(|p| p.wait), sorted(|p| p.sleep));
    let within = pairs.iter().filter(|p| p.wait <= p.sleep + allowed).count();
    let seen = format!(
        "waits: fastest {:?}, median {:?}, slowest {:?}; sleeps: fastest {:?}, \
         median {:?}, slowest {:?}; {within} of {} pairs within {allowed:?}",
        waits[0],
        waits[waits.len() / 2],
        waits[waits.len() - 1],
        sleeps[0],
        sleeps[sleeps.len() / 2],
        sleeps[sleeps.len() - 1],
        pairs.len(),
    );
    if waits[0] < ASKED {
        Err(format!("a wait ended early: {seen}"))
    } else if waits[0] > sleeps[0] + allowed {
        Err(format!("even the fastest wait was late: {seen}"))
    } else if within < pairs.len() / 4 {
        Err(format!("most waits were late: {seen}"))
    } else {
        Ok(seen)
    }
}

/// A doorbell wait that nobody rings, for `timeout`.
fn time_out(bell: &Doorbell, waiter: &mut Waiter, timeout: Duration) {
    let seen = bell.seen();
    assert!(!bell.wait(waiter, seen, timeout));
}

#[test]
fn a_precise_wait_times_out_on_time() {
    let (_memory, owner, _other) = doorbell_pair();
    let mut waiter = Waiter::precise().unwrap();
    let pairs = timed_pairs(PAIRS, |_| time_out(&owner, &mut waiter, ASKED));
    match on_time(&pairs) {
        Ok(seen) => eprintln!("{seen}"),
        Err(why) => panic!("{why}"),
    }
}

/// The measure above fails a wait that counts in whole milliseconds, made
/// here by rounding the timeout up as such a wait would.
#[test]
fn a_wait_counted_in_whole_milliseconds_is_found_late() {
    let (_memory, owner, _other) = doorbell_pair();
    let mut waiter = Waiter::precise().unwrap();
    let pairs = timed_pairs(PAIRS, |_| time_out(&owner, &mut waiter, WHOLE));
    let why = on_time(&pairs).expect_err("a millisecond wait passed for a precise one");
    eprintln!("{why}");
}

/// It also fails a wait that is on time now and then but usually a scheduler
/// tick (15.6 ms) late, which the fastest waits would not show. A hundred
/// pairs are enough to see it, and each costs 15 ms.
#[test]
fn a_wait_that_is_usually_late_is_found_late() {
    let (_memory, owner, _other) = doorbell_pair();
    let mut waiter = Waiter::precise().unwrap();
    let tick = Duration::from_micros(15_600);
    let pairs = timed_pairs(101, |i| {
        let late = if i % 10 == 0 { Duration::ZERO } else { tick };
        time_out(&owner, &mut waiter, ASKED + late);
    });
    let why = on_time(&pairs).expect_err("a usually late wait passed for a precise one");
    eprintln!("{why}");
}

#[test]
fn a_process_is_seen_to_end() {
    let me = ProcessWatch::open(current_pid()).unwrap();
    assert!(!me.has_exited());

    // The test binary itself, asked only to list its tests, exits at once.
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--list")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let watch = ProcessWatch::open(child.id()).unwrap();
    child.wait().unwrap();
    assert!(watch.has_exited());
    assert_eq!(watch.is_exact(), cfg!(any(windows, target_os = "linux")));
}

/// A process that has ended but that its parent has not reaped yet (a
/// zombie) has ended, for a watch that sees exactly.
#[test]
fn an_unreaped_process_is_seen_to_end_where_the_watch_is_exact() {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--list")
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let watch = ProcessWatch::open(child.id()).unwrap();
    if !watch.is_exact() {
        eprintln!("skipped: this system's watch checks the id");
        child.wait().unwrap();
        return;
    }
    // Not reaped: wait for the end without calling `wait`.
    let start = Instant::now();
    while !watch.has_exited() {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "never seen to end"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    child.wait().unwrap();
}

#[test]
fn a_thread_is_promoted_and_let_go() {
    std::thread::spawn(|| {
        for round in 0..2 {
            // A system without the scheduling service (some Windows Server
            // installations) refuses; that is reported, not hidden.
            match mare_sys::promote_current_thread() {
                Ok(promoted) => {
                    eprintln!("promoted: {}", promoted.is_promoted());
                    // Windows and macOS let any user ask; Linux depends on
                    // the user's real-time limit, so it is only reported.
                    if cfg!(any(windows, target_os = "macos")) {
                        assert!(promoted.is_promoted());
                    }
                }
                Err(error) => {
                    eprintln!("skipped: cannot promote a thread here: {error}");
                    return;
                }
            }
            // The second round promotes again once the first is let go.
            let _ = round;
        }
    })
    .join()
    .unwrap();
}
