# Goggles 2 Stream, part 2: the Windows app — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Turn part 1's command-line sender into the app the spec describes. A pilot installs it, plugs in the goggles, picks the simulator once, and flies, with no terminal and no driver tools.

**Architecture:**
- The part-1 sender loop becomes an **engine** on its own thread. It is started and stopped by the app, publishes a `Status`, and waits for its source and the goggles instead of failing.
- An **eframe/egui** window shows the spec's four lines (goggles, source, streaming, Stop/Advanced), with a tray icon to keep it running hidden.
- **Driver setup** is the part-1 SetupAPI script ported to Rust, run elevated from one button.
- DJI Assistant's **libusb0** driver gets its own `Goggles` backend over `DeviceIoControl`. That last task is gated on the owner.
- An **Inno Setup** per-user installer.

**Tech Stack:** Rust (as part 1), `eframe` 0.38 (egui; MIT/Apache), `tray-icon` 0.28 (MIT/Apache), `windows` 0.101 (adds SetupAPI, Shell, Console features), Inno Setup 6.7 (winget `JRSoftware.InnoSetup`).

**Spec:** `docs/superpowers/specs/2026-12-03-goggles2-stream-app-design.md` (approved 2026-12-03). It builds on part 1: `docs/superpowers/plans/2026-12-03-goggles2-stream-windows-sender.md`, `work/NOTES.md` 2026-12-04 entries. Driver setup reference: `work/scripts/bind-winusb.ps1`.

## Global Constraints

- **Anti-goals (spec):**
  - no setup that needs a terminal or manual driver tools;
  - no frame over 56,000 bytes;
  - no DJI binary, firmware or app code in the repo or the installer;
  - no latency or smoothness regression against part 1 (100 fps sent with a ≥100 Hz source; PC delay p50 ≈ 10 ms).
- **DJI Assistant installed:** use DJI's driver and **never replace it**. **No DJI Assistant:** offer a one-click WinUSB setup for MI_04 only, admin once.
- **App behaviour (spec, owner-agreed):**
  - starts and waits;
  - green status when goggles and Virtual Flight are up; "open More > DJI Virtual Flight" when the goggles answer but Virtual Flight isn't open;
  - the pilot picks a window or the whole screen, and the app remembers it;
  - streaming starts by itself when goggles and source are ready, stops on unplug, resumes on replug;
  - "Advanced" holds frame rate (default 100) and quality (default 25 Mbit/s);
  - a window size or resolution change needs no restart.
- **Name:** "Goggles 2 Stream" is a placeholder until the owner chooses. It's one constant in the code, `APP_NAME`, plus the installer script.
- **Licence:** GPL-3.0-or-later; dependencies GPL-compatible. The installer shows `LICENSE`.
- **The command line stays:** `goggles-stream --handshake`, `--window/--monitor` and the rest work as in part 1. No arguments starts the app window.
- **Errors:** as part 1, `Result<T, String>` with messages a pilot can read.
- **Tests:** `./test.sh` (exits with nextest's status). Hardware steps say so and need the owner.
- **Notes:** `work/NOTES.md` is append-only and dated, with evidence.

## Review Focus

1. **The simulator isn't running when the app starts and is started later.** Streaming begins by itself within ~1 s of its window appearing. Pinned by Task 2 `resolve_finds_a_window_that_appears_later`.
2. **The goggles are unplugged and replugged while the app is hidden in the tray.** It resumes by itself, starting with an IDR. Pinned by the session tests from part 1, plus Task 4 Step 7 (owner).
3. **The pilot cancels the admin prompt, or setup fails.** The app says so in its window and offers the button again. It never touches an interface that has another driver. Pinned by Task 3 `setup_refuses_other_drivers` and `cancelled_prompt_is_reported`.
4. **The settings file is missing, garbled or from a newer version.** Defaults apply, nothing crashes, unknown keys are kept. Pinned by Task 2 `settings_survive_garbage`.
5. **Stopping and starting streams many times in one session.** No leaked NVENC sessions (consumer GPUs allow only a few), no USB claim left behind. Pinned by Task 1 `engine_restarts_without_leaking`.

## File map

```
crates/goggles-stream/src/engine.rs     Engine thread: start/stop, Status, waits for source and goggles
crates/goggles-stream/src/stream.rs     the part-1 loop, now taking a Control (stop flag, status sink)
crates/goggles-stream/src/sources.rs    window/monitor list, Choice, resolve()
crates/goggles-stream/src/settings.rs   %APPDATA%\Goggles2Stream\settings.txt, key=value
crates/goggles-stream/src/driver.rs     DriverState detection, WinUSB setup, elevated relaunch
crates/goggles-stream/src/gui.rs        eframe app, tray, view::lines()
crates/goggles-stream/src/libusb0.rs    DJI Assistant's driver backend (Task 5)
installer/goggles2stream.iss            Inno Setup script
```

---

### Task 1: Engine — a restartable sender on its own thread

**Files:**
- Create: `crates/goggles-stream/src/engine.rs`
- Modify: `crates/goggles-stream/src/stream.rs`, `capture.rs`, `nvenc/mod.rs`, `main.rs`

**Interfaces:**
- Consumes: part 1's `stream::run` loop, `Capture`, `Converter`, `Encoder`, `Session`.
- Produces:
  - `pub struct Status { pub goggles: String /* session message */, pub ready: bool, pub source: Option<String> /* title */, pub streaming: bool, pub fps: f32, pub delay_p50_ms: f32, pub error: Option<String> }` (Clone, Default)
  - `pub struct Control { pub stop: Arc<AtomicBool>, pub status: Arc<Mutex<Status>> }`
  - `stream::run(o: Options, ctrl: &Control) -> Result<(), String>`: stops when `ctrl.stop` is set and updates `ctrl.status` once a second. The CLI passes a `Control` nobody reads.
  - `Engine::start(choice: sources::Choice, fps: u32, kbps: u32) -> Engine`, `Engine::status(&self) -> Status`, `Engine::stop(self)` (joins the thread). Until Task 2 exists, `Choice` is a stand-in: `enum Choice { Monitor(usize), Window(String) }`.
- Behaviour:
  - While the session isn't ready, the loop drains the capture but doesn't encode (no GPU work for nobody). On ready it starts with an IDR.
  - If the source can't be found or a capture error ends it, the engine reports it in `Status.error` and retries every 1 s. It doesn't exit.
  - Deferred part-1 minors now needed:
    - `Capture` closes its session and frame pool on drop;
    - `Encoder` keeps an `ID3D11Device` clone;
    - a 0×0 frame is skipped instead of reaching `fit_rect`.

- [ ] **Step 1: Write the failing test** `engine_restarts_without_leaking` (engine.rs): 10 cycles of `Engine::start(Choice::Monitor(0), 100, 25_000)` → wait until `status().streaming || status().goggles != ""` or 2 s → `stop()`. All 10 cycles start; no error mentions NVENC. Consumer NVENC refuses past a few open sessions, so a leak fails by cycle 9.
- [ ] **Step 2: Write the failing test** `stop_is_prompt`: `stop()` returns within 500 ms while the engine is waiting for goggles.
- [ ] **Step 3: Run** `./test.sh -p goggles-stream -E 'test(engine)'`. Expected: FAIL to compile.
- [ ] **Step 4: Implement** `engine.rs`, the `Control` plumbing in `stream.rs`, and the three deferred fixes. `main.rs` CLI mode keeps working.
- [ ] **Step 5: Run** `./test.sh`. Expected: all pass. Then a desk run `--monitor 0 --seconds 5` behaves as before.
- [ ] **Step 6 (owner, goggles):** 60 s of `--window "Brave"` with a video. Expected: ~100 fps sent with continuous motion. This also verifies part 1's grid fix, still open from part 1.
- [ ] **Step 7: Commit**: `goggles-stream: restartable engine on its own thread`.

### Task 2: Sources and settings

**Files:**
- Create: `crates/goggles-stream/src/sources.rs`, `crates/goggles-stream/src/settings.rs`

**Interfaces:**
- Produces:
  - `pub enum Choice { Monitor(usize), Window { exe: String, title: String } }`, replacing Task 1's stand-in.
  - `pub struct Entry { pub choice: Choice, pub label: String }`
  - `sources::list() -> Vec<Entry>`: monitors first ("Whole screen 1 (3440×1440)"), then visible, titled, non-tool, non-cloaked top-level windows of other processes ("Liftoff — Liftoff.exe").
  - `sources::resolve(choice: &Choice, entries: &[Entry]) -> Option<Source>`, a pure matcher:
    - for a window: same exe, preferring a title that contains the saved title, else any window of that exe;
    - for a monitor: by index.
    - The engine calls `resolve(choice, &list())` once a second until it matches.
  - `pub struct Settings { pub choice: Option<Choice>, pub fps: u32, pub kbps: u32, other: Vec<(String, String)> }`
  - `Settings::load(path) -> Settings` (never fails), `Settings::save(&self, path) -> Result<(), String>`, `settings::path() -> PathBuf` (`%APPDATA%\Goggles2Stream\settings.txt`).
  - File format: `key=value` lines. Keys: `source` (`monitor`|`window`), `monitor`, `exe`, `title`, `fps`, `kbps`. Unknown keys are kept on save.

- [ ] **Step 1: Write the failing tests.**
  - `resolve_prefers_same_exe_and_title`: entries with two Brave windows and a Notepad window; `Choice::Window{exe:"brave.exe", title:"YouTube"}` picks the Brave window whose title contains "YouTube", then any Brave window once that title is gone, and none when no Brave window exists.
  - `resolve_finds_a_window_that_appears_later` (Review Focus 1): `None` for a list without it, `Some` once the list gains it.
  - `settings_round_trip`: save then load in a temp dir gives equal values.
  - `settings_survive_garbage` (Review Focus 4): a file with binary junk, `fps=abc`, `fps=0`, `kbps=99999999` and a future key `color=blue` loads as the defaults for the bad values. Saving keeps `color=blue`.
  - `list_has_the_primary_monitor_first_and_not_ourselves`: `list()[0]` is monitor 0; no entry has our process's exe.
- [ ] **Step 2: Run** `./test.sh -p goggles-stream -E 'test(resolve) | test(settings) | test(list_)'`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** both modules. Window exe via `GetWindowThreadProcessId` + `QueryFullProcessImageNameW`. "Cloaked" via `DwmGetWindowAttribute(DWMWA_CLOAKED)`, which hides other virtual desktops and suspended UWP windows.
- [ ] **Step 4: Run** `./test.sh`. Expected: all pass.
- [ ] **Step 5: Commit**: `goggles-stream: source list, resolve, settings file`.

### Task 3: Driver state and one-click WinUSB setup

**Files:**
- Create: `crates/goggles-stream/src/driver.rs`
- Modify: `main.rs` (hidden `--setup-driver` mode), `Cargo.toml` (`Win32_Devices_DeviceAndDriverInstallation`, `Win32_Devices_Properties`, `Win32_UI_Shell`, `Win32_System_Registry` features)

**Interfaces:**
- Produces:
  - `pub enum DriverState { NotPlugged, NoDriver, WinUsb /* ready */, WinUsbNoGuid, Dji(String), Other(String) }`
  - `classify(service: Option<&str>, has_guid: bool) -> DriverState`, pure:
    - `None` → NoDriver;
    - `WinUSB` with GUID → WinUsb, without → WinUsbNoGuid;
    - `libusb0`, `libusbk` or a name containing `dji` → Dji(name);
    - else Other(name).
  - `detect() -> DriverState`: the present `USB\VID_2CA3&PID_0020&MI_04\*` devnode, its service (DEVPKEY_Device_Service), and `DeviceInterfaceGUIDs` in its Device Parameters key.
  - `setup() -> Result<(), String>`, needs admin:
    - refuses unless the state is NoDriver or WinUsbNoGuid;
    - binds winusb.inf's generic node with SetupAPI (as `bind-winusb.ps1`; pick the node by its INF section, `USB\MS_COMP_WINUSB`, not by its localized name);
    - sets `DeviceInterfaceGUIDs = {6990E3ED-001A-4873-985E-CCDBEEF076AE}` and restarts the devnode.
  - `setup_elevated() -> Result<(), String>`: `ShellExecuteExW` with verb `runas` on our own exe with `--setup-driver`, then waits.
    - Exit code 0 → Ok.
    - `ERROR_CANCELLED` (1223) from ShellExecuteExW → `Err("the setup needs admin rights: click Set up again and choose Yes")`.
    - Any other exit code → `Err` with the child's message (passed through a temp file).

- [ ] **Step 1: Write the failing tests.**
  - `classify_states`: every arm above, including `libusb0` → Dji.
  - `setup_refuses_other_drivers` (Review Focus 3): `setup_allowed(&DriverState::Dji("libusb0".into()))` and `Other("usbser")` are false; NoDriver and WinUsbNoGuid are true. (`setup_allowed` is the guard `setup` calls first.)
  - `cancelled_prompt_is_reported`: `elevation_error(1223)` reads "…choose Yes".
- [ ] **Step 2: Run** `./test.sh -p goggles-stream -E 'test(classify) | test(setup_) | test(cancelled)'`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** `driver.rs`.
- [ ] **Step 4: Run** `./test.sh`. Expected: all pass. With the goggles plugged in on this PC, `goggles-stream --driver-state` (a small debug flag) prints `WinUsb`.
- [ ] **Step 5 (owner, goggles):**
  - Device Manager > the goggles' "BULK Interface" (interface 4) > Uninstall device (keep "delete driver" unticked), then replug. `--driver-state` prints `NoDriver`.
  - `goggles-stream --setup-driver` from an admin terminal: `WinUsb`.
  - Then once more through `setup_elevated` via the Task 4 button.
- [ ] **Step 6: Commit**: `goggles-stream: driver state and one-click WinUSB setup`.

### Task 4: The app window and tray

**Files:**
- Create: `crates/goggles-stream/src/gui.rs`
- Modify: `main.rs` (no arguments → GUI; `#![windows_subsystem = "windows"]`, with `AttachConsole(ATTACH_PARENT_PROCESS)` in CLI mode so the terminal still gets output), `Cargo.toml` (`eframe`, `tray-icon`)

**Interfaces:**
- Consumes: `Engine`, `Status` (Task 1); `sources`, `Settings` (Task 2); `driver` (Task 3).
- Produces: `gui::run() -> Result<(), String>`. Also `view::lines(status: &Status, driver: &DriverState, choice: Option<&Entry>) -> Vec<Line>`, a pure function, where `Line { dot: Dot /* Green|Yellow|Grey|Red */, text: String, button: Option<Button> }` and `Button` is `ChangeSource | SetUpDriver | Stop | Start`.
- Window (spec mockup), 420×170 logical px:
  ```
  ● Goggles 2 connected · Virtual Flight
  Showing: Liftoff (window)     [Change]
  ● Streaming · 100 fps · PC delay 6 ms
                   [Stop]   Advanced ▸
  ```
  - Goggles line:
    - Grey "Plug in the goggles (USB-A to USB-C cable)" when not connected;
    - Yellow "Goggles 2 connected · open More > DJI Virtual Flight" when the session message has the hint;
    - Green "Goggles 2 connected · Virtual Flight" when ready;
    - Red "USB driver needed for the goggles" with [Set up] for NoDriver/WinUsbNoGuid.
  - Source line: "Showing: <label>" with [Change], which opens a list from `sources::list()`; picking saves the settings. Without a choice: "Pick what to show" with [Change]. With a choice that isn't running: "Liftoff isn't running: start it, or Change".
  - Streaming line: Green "Streaming · N fps · PC delay N ms" while streaming, Grey "Waiting for the goggles" or "Waiting for <source>" otherwise, Red with `Status.error`.
  - Advanced: frame rate (30–120, default 100) and quality (5–50 Mbit/s, default 25). A change restarts the engine and saves.
- Tray: an icon and a menu with Show and Quit. The window's close button hides it to the tray while streaming continues, and the first time the app says so in a tray balloon. A tray click shows the window. Quit stops the engine and exits.

- [ ] **Step 1: Write the failing tests** for `view::lines`:
  - `lines_when_waiting`: no goggles, no choice → Grey plug-in line, "Pick what to show" with ChangeSource.
  - `lines_when_not_in_virtual_flight`: Yellow line containing "open More > DJI Virtual Flight".
  - `lines_when_streaming`: Green "Goggles 2 connected · Virtual Flight", "Showing: Liftoff — Liftoff.exe", Green "Streaming · 100 fps · PC delay 6 ms", Stop button.
  - `lines_when_driver_missing`: Red line with SetUpDriver, whatever the session says.
- [ ] **Step 2: Run** `./test.sh -p goggles-stream -E 'test(lines_)'`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** `view::lines`, then `gui.rs` around it.
  - The GUI reads `Engine::status()` and `driver::detect()` (at most every 2 s) on each repaint, and requests a repaint every 250 ms.
  - Tray events go to `ctx.request_repaint()` through tray-icon's event handler, because egui doesn't run update while the window is hidden.
- [ ] **Step 4: Run** `./test.sh`. Expected: all pass.
- [ ] **Step 5: Desk check:** `cargo run --release -p goggles-stream` opens the window with no console. Change lists the monitors and Brave. Close hides to the tray, and Quit exits.
- [ ] **Step 6 (owner, goggles):** start the app, pick Brave, open Virtual Flight. Green lines appear and the picture shows in the goggles. Advanced: set 60 fps, and streaming continues at 60.
- [ ] **Step 7 (owner, goggles, Review Focus 2):**
  - Hide the app to the tray, unplug the goggles for 5 s and replug. The picture comes back without touching the app.
  - Quit Brave and start it again: the picture comes back.
- [ ] **Step 8: Append to NOTES.md** the owner checks with the owner's words. **Commit**: `goggles-stream: app window and tray`.

### Task 5: DJI Assistant's driver (libusb0) — owner-gated

**Files:**
- Create: `crates/goggles-stream/src/libusb0.rs`
- Modify: `usb.rs` (`open_goggles` tries WinUSB, then libusb0 when `driver::detect()` is Dji)

**Interfaces:**
- Produces: `libusb0::open() -> Result<Option<Arc<dyn Goggles>>, String>`.
  - It opens the `\\.\libusb0-NNNN` device (0001–0255) whose device descriptor is 2ca3:0020, claims interface 4, and does bulk writes to 0x04 and reads from 0x85 with timeouts. All through `DeviceIoControl` with the `libusb_request` layout from libusb-win32's `driver_api.h`.
  - Re-declare only the request struct and the IOCTL codes (`CTL_CODE(FILE_DEVICE_UNKNOWN, 0x80x, METHOD_*, FILE_ANY_ACCESS)`), with a comment citing the header.

- [ ] **Step 1 (owner decision):** "To support pilots who have DJI Assistant, I need DJI Assistant 2 installed on this PC. It will put DJI's driver on the goggles' interface 4 in place of the WinUSB one; the app's Set up button can switch it back. Install it?"
  - If no: stop here. The app shows "DJI's driver found: not supported yet" for `Dji` states, and this task waits.
- [ ] **Step 2:** with DJI Assistant installed, `--driver-state` prints `Dji(...)`. Record the service name, the driver version (expected 5.0.0.7) and the `\\.\libusb0-*` paths in NOTES.
- [ ] **Step 3: Write the failing test** `libusb0_request_layout`: `size_of::<LibusbRequest>()` and the field offsets match `driver_api.h`, with values copied from the header in the test.
- [ ] **Step 4: Implement** `libusb0.rs`. Then hardware check (owner, goggles): `goggles-stream --handshake` with DJI's driver gives `Virtual Flight session up`, and a 60 s Brave run gives ~100 fps with failed 0.
  - If DJI's driver turns out not to be libusb-win32-compatible (goggles-bridge's docs mention a modified 64-bit DLL): stop and report what was seen, with evidence in NOTES.
- [ ] **Step 5: Commit**: `goggles-stream: DJI Assistant's libusb0 driver`.

### Task 6: Installer

**Files:**
- Create: `installer/goggles2stream.iss`
- Modify: `.gitignore` (`/target/installer/`), `README.md` (install section)

**Interfaces:**
- Produces: `iscc installer\goggles2stream.iss` → `target\installer\Goggles2Stream-setup.exe`.
  - Per-user install (`PrivilegesRequired=lowest`; `{autopf}` maps to the user's Programs folder: no admin prompt).
  - Installs `goggles-stream.exe` and `LICENSE`, plus Start menu and optional desktop shortcuts, an uninstaller, and "Launch now" at the end.
  - Shows `LICENSE` (GPL-3.0) on a wizard page. Nothing from DJI.
  - The app version comes from `Cargo.toml` through `/DAppVersion=`.

- [ ] **Step 1:** `winget install JRSoftware.InnoSetup`. Then `cargo build --release -p goggles-stream` and `iscc /DAppVersion=0.2.0 installer\goggles2stream.iss`. Expected: the setup exe, under 15 MB.
- [ ] **Step 2: Desk check:** install on this PC without an admin prompt; Start menu > Goggles 2 Stream opens the window; uninstall removes the files and keeps `%APPDATA%\Goggles2Stream\settings.txt`.
- [ ] **Step 3 (owner):** the same install from the owner's point of view: "installed → flying in the goggles" without reading anything beyond the app window (spec success line 1). Record the owner's words in NOTES.
- [ ] **Step 4: Commit**: `Installer (Inno Setup, per-user)`.
