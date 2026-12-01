# Changelog

What changed in MARÉ, newest first. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/). Before 1.0, a minor version may
break the protocol and the API.

## Unreleased

### Manguebyte 0.2.0

- `mare-manguebyte` is pinned to Manguebyte 44da4f1 (was 3369941), still a
  fixed revision of its public repository, at version 0.2.0. The backend
  needed no change. `Standalone::start_on` now takes the manager and the
  options only (the MIDI output moved into the settings), which the
  standalone test follows. On Windows the framework now brings its
  `manguebyte-wasapi` crate.

### Clearer errors when there is no hub to use

- `mare_client::probe` no longer reports the registry a dead hub left behind
  (not on Windows) as a running hub: it is `ConnectError::NoHub`, as
  `Client::connect` says it.
- A registry of another major version is `ConnectError::BadRegistry` whatever
  its hub state reads as, not "the hub is not running"; so are a state no hub
  writes, and a hub process id of zero. A registry of no bytes (a hub between
  making it and giving it a size) is `ConnectError::HubNotRunning`.
- A registry the system will not let the user open is `ConnectError::Io`
  ("the operating system refused: ..."), no longer `NoHub`.
- `LayoutError`'s messages say "layout major version" and the longest client
  name, 64 bytes.
- `mare-client` has tests of these errors, on registries made by hand, among
  them every byte of the header and control block damaged: none panics.

### Tests that hold what they measure

- `docs/LAYOUT.md` states layout minor version 4 in both header tables (it
  said 2), and a test holds its versions to the ones the code writes.
- The precise wait's timing test judges each wait against the system's own
  sleep of the same length, measured beside it, instead of fixed figures that
  a busy machine broke; two tests show it fails late waits (TECH_DEBT 13).

### Latency, said to programs (layout 0.4)

- The registry's control block says the device's latency: frames from a
  cycle's first input frame entering the device to the cycle's start, and
  from the cycle's start to its first output frame leaving it, with where
  the figures come from (unknown, worked out from the driver's figures, or
  measured). The hub may change them while it runs. `include/mare.h` and
  `docs/LAYOUT.md` follow.
- `Device::latency` (`DeviceLatency`): what a device reports, published by
  the hub when it starts; `RunningHub::set_latency` publishes another (a
  measured figure, say) and `RunningHub::latency` reads it back. An
  aggregate reports its master's. `FakeDevice::with_latency` for tests.
- The WASAPI device works an estimate out of WASAPI's figures: in exclusive
  mode the buffer (or the driver's stream latency, if longer), in shared
  mode what is still queued when the hub writes plus the driver's stream
  latency, and for an input its capture buffer plus the queue's cushion.
  What the converters and the bus add is not in it. Its parts are now
  `WasapiDevice::latency_parts`.
- `mare_client`: `HubInfo::latency` and `Client::latency` (live), as a
  `HubLatency` with its `LatencySource`.
- The C library: `mare_client_latency` and `mare_latency` (ABI 0.2). The
  library is now `mareclient` (`mareclient.dll`, `libmareclient.so`), so
  that its files no longer collide with the `mare` program's.
- `mare-manguebyte` hands the latencies to the program in each block's
  `CallbackInfo` (`output_latency`, `input_latency`), read every cycle
  without allocating, so a change reaches it at once.
- `mare run --output-latency N --input-latency N` publishes figures
  measured with a loopback cable in place of the estimate (both are needed
  when the hub has inputs); `mare run` and `mare probe` show the latency and
  where it comes from.

### The `mare` program (`mare-cli`)

- `mare devices` lists the output and input devices, opening none.
- `mare run` runs a hub on a device until Ctrl+C (or `--seconds`): the
  system's default output or one named by its id or part of its name
  (a name that fits several devices is refused, listing them), shared or
  `--exclusive`, with `--period`, `--rate` and `--clients`. `--input` opens
  a capture device beside the output; each `--follow` joins another output
  device to it, on its own clock, resampled, its channels after the first
  device's. It prints what each device is (format, period, buffer, the
  driver's stream latency), clients joining and leaving, a follower that
  stops (the hub carries on without it), a warning if a thread runs at
  ordinary priority, a status line every second on a terminal, and at the
  end the counters and each follower's drift, silences and added latency.
- `mare run --null` runs a hub on no device, silence timed by the system
  clock, on any system: for trying programs without a sound card.
- `mare probe` shows a running hub: rate, period, channels, process.
- Tests run the program itself on its null device (a client joins, plays
  and leaves; a second hub of the same name is refused; probing), and a
  session with two fake followers at +300 and −200 ppm; none opens a sound
  card. Nothing automated runs it on a real device.

### Drift correction (`mare-drift`)

- `Resampler`: a variable-ratio resampler (Kaiser-windowed sinc, 64 taps,
  256 phases, interpolated between phases, unity gain at DC) whose ratio may
  change every output frame. Against exact sines its error is −91 to
  −123 dB RMS at ratios within ±1000 ppm, fixed or swept, up to 18 kHz at
  48 kHz; input pushed in pieces of any size gives the same output bit for
  bit.
- `RatioController`: a proportional-integral loop on a queue's level, after
  a low-pass filter, that sets the ratio and estimates the drift. Over two
  simulated hours at −300 to +500 ppm it never lets the queue empty or
  overflow, and its estimate settles within 0.2 ppm (3 ppm with ±30 frames
  of timing error); it follows a clock wandering ±20 ppm and absorbs a
  sudden change of 400 ppm. A sine crossing the closed loop comes out at
  −102 dB RMS against the exact sine: no frame dropped, repeated or moved.
- `link`: a lock-free single-producer single-consumer queue between two
  clocks. The producer stamps each packet's arrival; the consumer resamples
  at its own pace, its ratio set from the level measured finer than a
  packet. It starts at its target (a consumer that starts late, or returns
  after an overflow, throws away the oldest frames), hands out counted
  silence while it is dry and resumes where it stopped. A sine crosses
  clocks 200 and 400 ppm apart, with up to 0.5 ms of arrival jitter, at
  −103.5 dB RMS; nothing allocates after it is made.
- [ADR 0001](docs/adr/0001-drift-correction-by-queue-level.md): why drift
  is corrected by the queue's level, measured finer than a packet.

### Manguebyte backend (`mare-manguebyte`)

- `MareBackend` implements `manguebyte_devices::AudioBackend`: given to
  `DeviceManager::with_audio_backend`, it lists every running hub it is
  told of as a device (input and output as its device has them), describes
  each at the hub's rate and period with up to its device's channels, and
  plays a stream as a client of the hub, the program's callback on the
  client's cycle thread at real-time priority. A hub that stops is
  reported as a lost stream, which the manager restarts when the hub
  returns. A rate the hub does not run at, or an input and output on two
  hubs, is refused. Manguebyte is a dependency at a fixed revision of its
  public repository, without its MIDI feature (MIDI stays with the
  manager).
- Tests run only on MARÉ's own hubs, on fake devices: the listing and
  descriptions, a device manager playing through a hub (every input sample
  as recorded, the output on the device, the loss reported when the hub
  stops), refusals, a cycle thread that never allocates, and a plugin
  played by Manguebyte's standalone (`Standalone::start_on`) through a hub:
  303 cycles, none late, the device playing exactly what the plugin made.
  Pinned to Manguebyte 3369941, the first with `start_on`.

### C and C++ client library (`mare-capi`)

- `mareclient.dll` (with `mareclient.dll.lib`), `libmareclient.so` and
  `libmareclient.dylib` (not `mare`, which names the program, nor
  `mare_client`, which names the Rust client), and
  static libraries, export the client side for C: `mare_connect`,
  `mare_wait_cycle` / `mare_try_cycle` / `mare_run` with a callback, the
  `mare_cycle_*` accessors for audio and events, real-time promotion, and a
  status code for every failure. `include/mare_client.h` declares them;
  `include/mare_client.hpp` wraps them for C++17 (RAII, lambdas, an
  exception on a failed connection, nothing thrown on the cycle path).
  The configuration carries its own size, so later versions can grow it.
- Tests compile a C and a C++ client with Microsoft's compiler on Windows
  and gcc on Linux and run each against a hub: every input sample arrives
  as the device recorded it, the outputs reach the device, events reach
  the hub, and the structures have the sizes Rust gives them.

### Aggregate device (`mare-hub`)

- `aggregate` makes an `Aggregate`, a `Device` of a master and followers,
  and a `Follower` for each, which `Follower::spawn` runs on a thread of
  its own at real-time priority. The master paces the hub and its channels
  come first; each follower's audio crosses through two links, resampled
  to the master's clock and back. A follower at another sample rate is
  refused (`RateMismatch`). The drift estimate and added latency of each
  direction are reported (`capture_stats`, `playback_stats`, and their
  latencies).
- On fake devices 300 ppm fast and 500 ppm slow, a sine crosses both ways
  at −103.5 dB RMS against where it came from, never starved, the drift
  estimated within 11 ppm in 30 s; a hub runs on an aggregate with its
  follower on a thread; neither side allocates.
- `Device` is implemented for `Box<D>`, `AudioBlock::channels_mut` gives a
  run of a block's channels as a block, and `FakeDevice::with_skew` runs a
  fake device's clock fast or slow.

### WASAPI (`mare-wasapi`)

- Shared mode falls back to `IAudioClient` at the engine's default period
  where `IAudioClient3` is missing, and `OpenOptions::small_shared_periods`
  can ask for that path.

- `WasapiDevice`, a `mare_hub::Device` for a WASAPI render endpoint,
  event-driven, in exclusive mode (the device's own format, negotiated
  from 32-bit float down to 16-bit integer, and its smallest period, with
  the realignment a driver may ask for) or in shared mode with
  `IAudioClient3`'s small periods. The cycle thread waits on the device's
  event and hands it each period's mix, converted to the device's format,
  without allocating. `render_endpoints` lists outputs without opening them;
  `Latency` gives the period, the buffer and the driver's stream latency.
- Duplex: `WasapiDevice::open_duplex` opens a capture endpoint beside the
  output, in the same mode and at the same sample rate, and
  `capture_endpoints` lists inputs. The output paces the cycle; each cycle
  takes the input's packets into a `fifo::CaptureFifo` and hands the hub
  one period. The queue starts with a period of cushion, places packets by
  their position on the device's clock (in exclusive mode the Realtek input
  hands every packet over twice; repeats are left out, gaps become
  silence; only in exclusive mode, because in shared mode positions count
  the device's frames, 441 for every 480 of the stream on the Realtek
  microphone), and keeps its backlog bounded, counting every correction.
  `CaptureMonitor` publishes the counters for another thread to read live.
  `examples/meter.rs` prints an input's level as a client reads it, with a
  timeline of what the input delivered.
- `format`: conversion between the hub's floats and 32-bit float, 16-bit,
  24-bit (packed or in 32) and 32-bit integer, clamped, NaN as silence, a
  round trip within half a step.
- Tests play silence only and never open a device named UMC or Behringer;
  the exclusive-mode test is run by hand. `examples/tone.rs` plays a quiet
  sine through a named device, for trying MARÉ by hand;
  [docs/HARDWARE.md](docs/HARDWARE.md) records what was tried.

### Doorbells on Linux

- A waiting thread sleeps on the doorbell's counter with a futex instead
  of polling it; ringing wakes it with `FUTEX_WAKE`. With a hundred
  clients under WSL, the hub's longest wait was 1.04 ms and no client was
  late. macOS still polls.

### Real-time priority

- `mare_sys::promote_current_thread` registers a thread with MMCSS as
  "Pro Audio" on Windows. The hub's cycle thread and `Client::run` use it.
  With a hundred client threads, the hub's longest wait fell from 21.8 ms
  to between 1.3 and 4.1 ms, on a budget of 3.7 ms.

### Protocol (`mare-protocol`)

- Layout 0.3: the registry's control block says how many channels the
  hub's device records and plays (`device_inputs` and `device_outputs`,
  offsets 20 and 24, reserved before; zero means a hub that does not say).
- Layout 0.2: the registry's control block gives the housekeeper a
  doorbell of its own (`keeper_bell`, offset 16, reserved in 0.1), which a
  client rings when it asks to be adopted or leaves.

- `include/mare.h`: the layout in C (C11 or C++11), with the structures,
  the constants, a layout computation and static checks of every size and
  offset. A test compiles and runs a C program with it and compares its
  layout with the Rust one over 360 configurations, and compiles it as C++.

- The shared-memory layout, version 0.1, described byte by byte in
  [docs/LAYOUT.md](docs/LAYOUT.md): the hub's registry (header, control
  block, one 64-byte slot per client), the client segment (header, control
  block, audio channels, two rings of timestamped UMP events), C layout,
  offsets instead of pointers, 64-byte aligned blocks, little-endian. Every
  offset follows from five numbers, and a reader refuses a header whose
  offsets differ from the ones it computes. No dependencies, no standard
  library.
- Single-producer single-consumer rings of `UmpEvent` (a frame time and four
  words) that report corruption instead of reading out of bounds, and the
  UMP packet length of each message type.
- Tests read and write segments through the documented offsets alone, as a
  program in another language would, and check the structures against them.

### System (`mare-sys`)

- `interrupt_flag`: Ctrl+C, Ctrl+Break and closing the console on Windows,
  `SIGINT` and `SIGTERM` elsewhere, set a flag instead of ending the
  process, so that a hub stops cleanly; a second request ends it at once.

- `Doorbell::wait_kind` says how a doorbell's waiter waits: on an event,
  a futex, `os_sync`, or by polling.

- `promote_current_thread` asks for `SCHED_FIFO` on Linux (within the
  user's `RLIMIT_RTPRIO`; a refusal is reported, not an error) and for a
  Mach time-constraint policy on macOS.
- Doorbells on macOS 14.4 and later sleep on the counter with
  `os_sync_wait_on_address`, shared between processes; older macOS polls.
- `Waiter::watching`: on Windows a wait also ends when a given process
  does. A client's waits watch its hub, so it learns of the hub's death in
  a few milliseconds instead of at its next 100 ms timeout.

- On Linux a `ProcessWatch` holds a `pidfd`, so a client that ends is
  seen exactly, reaped by its parent or not, and a reused process id
  cannot hide it. `ProcessWatch::is_exact` says whether a watch sees the
  end exactly (Windows and Linux) or by checking the id (elsewhere).

- On Windows every mapping and event is created with a protected access
  list that allows the current user and nobody else, instead of the token's
  default list (which also allows SYSTEM and administrators).
  `SharedMemory::is_private_to_user` reads it back.

- Named shared memory (file mappings on Windows, `shm_open` elsewhere),
  doorbells (a counter in shared memory, plus a named auto-reset event on
  Windows), a high-resolution waitable timer for the hub's sub-millisecond
  waits, and a watch that tells when a process has ended.

### Client (`mare-client`)

- `probe` says how a hub runs (rate, period, its device's channels)
  without connecting or taking a slot, for a program that lists the hubs
  it could use; `HubInfo` carries the device's channels.
- `Client::connect` takes a slot in a hub's registry, creates the client's
  segment and doorbell, and waits to be adopted. `try_cycle`, `wait_cycle`
  and `run` run the client's cycle without allocating: read inputs and
  events, write outputs and events, mark the cycle done, ring the hub.

### Hub (`mare-hub`)

- A slot claimed with no process id for longer than `CLAIM_GRACE` (1 s)
  is freed: its client died before saying who it was.

- The housekeeper sleeps on its doorbell instead of looking at the
  registry every 2 ms; `HubConfig::housekeeping_interval` (20 ms) bounds
  its sleep. The engine rings it when it lets a client go.

- The hub reads each sample of a client's outputs with a volatile read, so
  a client that writes after marking a cycle done can only spoil the mix,
  not cause undefined behaviour in the hub.

- A client sets a ready flag (client flags bit 1) when its audio thread
  first waits for a cycle, and the hub wakes, and counts as late, only
  ready clients: a client adopted while still connecting no longer starts
  with missed cycles.

- The `Engine` runs one cycle a period: it wakes each idle client with a
  deadline (70 % of the period by default), mixes the outputs of the clients
  that finish in time, counts the late ones, and does not wake or touch a
  client still on an earlier cycle. It never allocates, frees or locks.
- The `Housekeeper` adopts clients after validating their segments, refuses
  those it cannot trust with a reason, and frees those that leave or whose
  process ends, once the engine has let go of them.
- `mare_hub::start` runs both on their own threads; `mare_hub::create`
  returns them for a test to drive.
- A fake device and a fake clock make the cycle deterministic in tests.
- Tested: forty clients mixed, a late client losing only its own output, a
  busy client left alone, a hung client never holding the hub past its
  budget, slots freed and reused, events both ways, hostile segments
  refused, a hundred clients on their own threads, a client in another
  process killed in the middle of a cycle, and no heap calls on the cycle
  path of either side.
