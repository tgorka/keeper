// Spike D2.1 (E02 S1), macOS shell: a minimal AppKit bundle standing in for
// keeper's Tauri shell. Throwaway; nothing ships.
//
// Modes:
// - shell: KEEPER_SHELL_FD is set (keeperd-probe's daemon exec'd this binary
//   with one end of a socket pair). Adopt the fd (validate, close-on-exec,
//   unset the variable), call probe.decide over the pair (Local) and over
//   wire.sock (NOT_FOUND), show a window, take links as Apple events.
// - launcher: no KEEPER_SHELL_FD (LaunchServices started a fresh instance for
//   a keeper-spike-d21:// link). Dial wire.sock, send probe.link, exit. It
//   never holds a Local channel.
// - `--impostor <pid>`: task_for_pid on the shell, as a same-uid process.
// - `--windows <pid>`: the window server's windows owned by <pid>.

import AppKit
import Darwin
import Foundation

let environment = ProcessInfo.processInfo.environment
let spikeRoot = environment["KEEPER_SPIKE_ROOT"]
    ?? FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("keeper-spike-d21").path
let dataDir = environment["KEEPER_PROBE_DATA"] ?? "\(spikeRoot)/data"
let logPath = "\(spikeRoot)/logs/swift.log"

let stamp: ISO8601DateFormatter = {
    let f = ISO8601DateFormatter()
    f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
    return f
}()

/// `log` runs on the main thread and on the pair's reader thread: one lock
/// guards the shared formatter and the file append (review LOW 8).
let logLock = NSLock()

func log(_ message: String) {
    logLock.lock()
    defer { logLock.unlock() }
    let line = "\(stamp.string(from: Date())) KeeperSpike pid=\(getpid()) \(message)\n"
    let data = Data(line.utf8)
    FileHandle.standardError.write(data)
    if let handle = FileHandle(forWritingAtPath: logPath) {
        handle.seekToEndOfFile()
        handle.write(data)
        handle.closeFile()
    } else {
        FileManager.default.createFile(atPath: logPath, contents: data)
    }
}

func json(_ value: Any?) -> String {
    guard let value, JSONSerialization.isValidJSONObject(value),
          let data = try? JSONSerialization.data(withJSONObject: value, options: [.sortedKeys])
    else { return String(describing: value) }
    return String(decoding: data, as: UTF8.self)
}

/// JSON lines over a blocking descriptor.
final class LineChannel {
    let fd: Int32
    private var buffer = [UInt8]()

    init(fd: Int32) { self.fd = fd }

    @discardableResult
    func send(_ object: [String: Any]) -> Bool {
        guard var bytes = try? [UInt8](JSONSerialization.data(withJSONObject: object)) else { return false }
        bytes.append(10)
        var sent = 0
        while sent < bytes.count {
            let n = bytes[sent...].withUnsafeBytes { write(fd, $0.baseAddress, $0.count) }
            if n <= 0 { return false }
            sent += n
        }
        return true
    }

    func readLine() -> [String: Any]? {
        while true {
            if let end = buffer.firstIndex(of: 10) {
                let line = Data(buffer[..<end])
                buffer.removeFirst(end + 1)
                return (try? JSONSerialization.jsonObject(with: line)) as? [String: Any]
            }
            var chunk = [UInt8](repeating: 0, count: 65536)
            let n = chunk.withUnsafeMutableBytes { read(fd, $0.baseAddress, $0.count) }
            if n <= 0 { return nil }
            buffer.append(contentsOf: chunk[0..<n])
        }
    }
}

// MARK: the pair (shell mode)

enum AdoptError: Error, CustomStringConvertible {
    case unset, notANumber(String), stdio(Int32), notOpen(Int32), notASocket(Int32), cloexec(Int32)
    var description: String {
        switch self {
        case .unset: return "KEEPER_SHELL_FD is not set"
        case let .notANumber(v): return "KEEPER_SHELL_FD=\(v) is not a descriptor number"
        case let .stdio(fd): return "KEEPER_SHELL_FD=\(fd) names a standard stream"
        case let .notOpen(fd): return "KEEPER_SHELL_FD=\(fd) is not open"
        case let .notASocket(fd): return "KEEPER_SHELL_FD=\(fd) is not a socket"
        case let .cloexec(fd): return "could not set close-on-exec on \(fd)"
        }
    }
}

/// Adopt the pair end, first thing in the process: validate it, make it
/// close-on-exec again and forget the variable.
func adoptShellFd() -> Result<Int32, AdoptError> {
    guard let text = environment["KEEPER_SHELL_FD"] else { return .failure(.unset) }
    unsetenv("KEEPER_SHELL_FD")
    guard let fd = Int32(text.trimmingCharacters(in: .whitespaces)) else { return .failure(.notANumber(text)) }
    if fd <= 2 { return .failure(.stdio(fd)) }
    if fcntl(fd, F_GETFD) == -1 { return .failure(.notOpen(fd)) }
    var st = stat()
    if fstat(fd, &st) != 0 { return .failure(.notOpen(fd)) }
    if (st.st_mode & S_IFMT) != S_IFSOCK { return .failure(.notASocket(fd)) }
    // A Unix stream socket, not merely a socket (review MED 4).
    var kind: Int32 = 0
    var kindLen = socklen_t(MemoryLayout<Int32>.size)
    if getsockopt(fd, SOL_SOCKET, SO_TYPE, &kind, &kindLen) != 0 || kind != SOCK_STREAM {
        return .failure(.notASocket(fd))
    }
    var addr = sockaddr_storage()
    var addrLen = socklen_t(MemoryLayout<sockaddr_storage>.size)
    let named = withUnsafeMutablePointer(to: &addr) {
        $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { getsockname(fd, $0, &addrLen) }
    }
    if named != 0 || Int32(addr.ss_family) != AF_UNIX { return .failure(.notASocket(fd)) }
    if fcntl(fd, F_SETFD, FD_CLOEXEC) == -1 { return .failure(.cloexec(fd)) }
    return .success(fd)
}

/// The pair: synchronous calls before the run loop, then a reader thread
/// that logs the daemon's events.
final class Pair {
    let channel: LineChannel
    private var next = 1
    private let lock = NSLock()

    init(fd: Int32) { channel = LineChannel(fd: fd) }

    private func nextId() -> Int {
        lock.lock()
        defer { lock.unlock() }
        next += 1
        return next - 1
    }

    func call(_ op: String, _ input: [String: Any] = [:]) -> [String: Any]? {
        let id = nextId()
        guard channel.send(["id": id, "op": op, "input": input]) else { return nil }
        while let frame = channel.readLine() {
            if (frame["id"] as? Int) == id { return frame }
            log("pair event before the run loop: \(json(frame))")
        }
        return nil
    }

    /// A call whose reply `follow` reads and logs.
    func notify(_ op: String, _ input: [String: Any]) {
        channel.send(["id": nextId(), "op": op, "input": input])
    }

    func follow() {
        Thread.detachNewThread { [channel] in
            while let frame = channel.readLine() {
                if frame["event"] != nil {
                    log("link delivered to the shell over its pair event=\(json(frame))")
                } else {
                    log("pair reply \(json(frame))")
                }
            }
            log("the daemon closed the pair")
            DispatchQueue.main.async { NSApp.terminate(nil) }
        }
    }
}

// MARK: wire.sock (every mode)

let crockford = Array("0123456789ABCDEFGHJKMNPQRSTVWXYZ")

/// A canonical ULID-shaped call id (26 Crockford characters, first ≤ 7).
func callId() -> String {
    var id = String(crockford[Int.random(in: 0..<8)])
    for _ in 1..<26 { id.append(crockford[Int.random(in: 0..<32)]) }
    return id
}

func dialWire() -> LineChannel? {
    let path = "\(dataDir)/wire/wire.sock"
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    if fd < 0 { return nil }
    _ = fcntl(fd, F_SETFD, FD_CLOEXEC)
    var addr = sockaddr_un()
    addr.sun_family = sa_family_t(AF_UNIX)
    let bytes = Array(path.utf8)
    guard bytes.count < MemoryLayout.size(ofValue: addr.sun_path) else { close(fd); return nil }
    withUnsafeMutableBytes(of: &addr.sun_path) { raw in
        for (i, b) in bytes.enumerated() { raw[i] = b }
    }
    addr.sun_len = UInt8(MemoryLayout<sockaddr_un>.size)
    let rc = withUnsafePointer(to: &addr) {
        $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
            connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
        }
    }
    if rc != 0 { close(fd); return nil }
    let channel = LineChannel(fd: fd)
    channel.send(["type": "hello", "wire": ["keeper.wire.v1"], "client": "KeeperSpike/1"])
    guard let hello = channel.readLine(), hello["type"] as? String == "hello" else { close(fd); return nil }
    return channel
}

/// One call on a fresh connection: the reply frame, or nil.
func wireCall(_ op: String, _ input: [String: Any] = [:], door: String = "cli") -> [String: Any]? {
    guard let channel = dialWire() else { return nil }
    defer { close(channel.fd) }
    let id = callId()
    channel.send(["type": "call", "call_id": id, "operation": op, "door": door, "input": input])
    while let frame = channel.readLine() {
        if frame["call_id"] as? String == id, frame["type"] as? String == "reply" { return frame }
    }
    return nil
}

func outcome(_ reply: [String: Any]?) -> String {
    guard let reply else { return "no reply" }
    if let error = reply["error"] as? [String: Any] {
        return "error \(error["code"] ?? "?") (\(error["reason"] ?? error["message"] ?? ""))"
    }
    return "ok \(json(reply["output"]))"
}

/// Run `/bin/sh -c script` with posix_spawn and return its standard output.
func spawnCapture(_ script: String) -> String {
    var fds: [Int32] = [0, 0]
    guard pipe(&fds) == 0 else { return "pipe failed" }
    _ = fcntl(fds[0], F_SETFD, FD_CLOEXEC)
    _ = fcntl(fds[1], F_SETFD, FD_CLOEXEC)
    var actions: posix_spawn_file_actions_t?
    posix_spawn_file_actions_init(&actions)
    posix_spawn_file_actions_adddup2(&actions, fds[1], 1)
    let argv: [UnsafeMutablePointer<CChar>?] = ["/bin/sh", "-c", script].map { strdup($0) } + [nil]
    var pid: pid_t = 0
    let rc = posix_spawn(&pid, "/bin/sh", &actions, nil, argv, environ)
    argv.forEach { free($0) }
    posix_spawn_file_actions_destroy(&actions)
    close(fds[1])
    defer { close(fds[0]) }
    guard rc == 0 else { return "posix_spawn failed: \(rc)" }
    var output = [UInt8]()
    var chunk = [UInt8](repeating: 0, count: 4096)
    while true {
        let n = chunk.withUnsafeMutableBytes { read(fds[0], $0.baseAddress, $0.count) }
        if n <= 0 { break }
        output.append(contentsOf: chunk[0..<n])
    }
    var status: Int32 = 0
    waitpid(pid, &status, 0)
    return String(decoding: output, as: UTF8.self).replacingOccurrences(of: "\n", with: " ")
}

// MARK: the app

final class Delegate: NSObject, NSApplicationDelegate {
    let pair: Pair?
    var window: NSWindow?

    init(pair: Pair?) { self.pair = pair }

    func applicationWillFinishLaunching(_: Notification) {
        // Before launch finishes, so a link that launched us is not missed.
        NSAppleEventManager.shared().setEventHandler(
            self, andSelector: #selector(handleURL(_:reply:)),
            forEventClass: AEEventClass(kInternetEventClass), andEventID: AEEventID(kAEGetURL))
    }

    func applicationDidFinishLaunching(_: Notification) {
        if pair == nil, !showMode {
            log("launcher: no KEEPER_SHELL_FD; waiting for the link that launched this instance")
            DispatchQueue.main.asyncAfter(deadline: .now() + 5) {
                log("launcher: no link arrived; exiting")
                NSApp.terminate(nil)
            }
            return
        }
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 420, height: 160),
            styleMask: [.titled, .closable], backing: .buffered, defer: false)
        window.title = "keeper-spike-d21"
        let label = NSTextField(labelWithString: "keeper-spike-d21: a shell started by keeperd-probe")
        label.frame = NSRect(x: 20, y: 70, width: 380, height: 24)
        window.contentView?.addSubview(label)
        window.center()
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        self.window = window
        pair?.follow()
        log("shell.ready: window shown, waiting for links (Apple events) and pair events")
        DispatchQueue.main.asyncAfter(deadline: .now() + 2) { [weak self] in self?.selfReport() }
    }

    /// What this process sees of its own window, two seconds in.
    func selfReport() {
        guard let window else { return }
        let mine = (CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as? [[String: Any]] ?? [])
            .filter { ($0[kCGWindowOwnerPID as String] as? Int).map(pid_t.init) == getpid() }
        let onscreen = mine.contains { $0[kCGWindowIsOnscreen as String] as? Bool ?? false }
        let env = ProcessInfo.processInfo.environment
        log("shell.window active=\(NSApp.isActive) visible=\(window.isVisible) "
            + "occluded_visible=\(window.occlusionState.contains(.visible)) number=\(window.windowNumber) "
            + "cg_onscreen=\(onscreen) policy=\(NSApp.activationPolicy().rawValue) "
            + "XPC_SERVICE_NAME=\(env["XPC_SERVICE_NAME"] ?? "unset") ppid=\(getppid())")
    }

    @objc func handleURL(_ event: NSAppleEventDescriptor, reply _: NSAppleEventDescriptor) {
        let url = event.paramDescriptor(forKeyword: AEKeyword(keyDirectObject))?.stringValue ?? ""
        if let pair {
            log("link delivered to the shell via Apple event url=\(url)")
            // Tell the daemon over the pair, so its log shows the shell got it.
            pair.notify("probe.ping", ["url": url])
            NSApp.activate(ignoringOtherApps: true)
        } else {
            let started = Date()
            let reply = wireCall("probe.link", ["url": url])
            let ms = Int(Date().timeIntervalSince(started) * 1000)
            log("launcher: link sent over wire.sock url=\(url) answer=\(outcome(reply)) elapsed_ms=\(ms)")
            NSApp.terminate(nil)
        }
    }
}

func impostor(_ pid: pid_t) -> Never {
    // A refusal for a process that is not there proves nothing (review MED 3).
    if kill(pid, 0) != 0 {
        log("impostor attempt=\"task_for_pid \(pid)\" outcome=\"inconclusive\" how=\"no such process before the attempt\"")
        exit(3)
    }
    var task: mach_port_t = 0
    let kr = task_for_pid(mach_task_self_, pid, &task)
    let name = String(cString: mach_error_string(kr))
    if kr == KERN_SUCCESS {
        log("impostor attempt=\"task_for_pid \(pid)\" outcome=\"TAKEN\" how=\"a task port for the shell\"")
        exit(1)
    }
    if kill(pid, 0) != 0 {
        log("impostor attempt=\"task_for_pid \(pid)\" outcome=\"inconclusive\" how=\"the target exited during the attempt (kr=\(kr))\"")
        exit(3)
    }
    log("impostor attempt=\"task_for_pid \(pid)\" outcome=\"refused\" how=\"kr=\(kr) \(name)\"")
    exit(0)
}

/// The window server's list, as hyprctl clients is on Linux.
func windows(_ pid: pid_t) -> Never {
    let all = CGWindowListCopyWindowInfo([.optionAll], kCGNullWindowID) as? [[String: Any]] ?? []
    let owned = all.filter { ($0[kCGWindowOwnerPID as String] as? Int).map(pid_t.init) == pid }
    for window in owned {
        let name = window[kCGWindowName as String] as? String ?? "(name hidden)"
        let owner = window[kCGWindowOwnerName as String] as? String ?? "?"
        let layer = window[kCGWindowLayer as String] as? Int ?? -1
        let onscreen = window[kCGWindowIsOnscreen as String] as? Bool ?? false
        print("window owner=\(owner) pid=\(pid) name=\(name) layer=\(layer) onscreen=\(onscreen)")
    }
    print("windows owned by \(pid): \(owned.count)")
    exit(0)
}

// MARK: main

let arguments = CommandLine.arguments
/// `--windows <pid>` / `--impostor <pid>`: a missing or bad pid is an error,
/// never a fall-through into launcher mode (review MED 3).
func pidArgument(_ flag: String) -> pid_t? {
    guard let i = arguments.firstIndex(of: flag) else { return nil }
    guard i + 1 < arguments.count, let pid = pid_t(arguments[i + 1]), pid > 0 else {
        log("\(flag) needs a pid")
        exit(2)
    }
    return pid
}
if let pid = pidArgument("--windows") {
    windows(pid)
}
if let pid = pidArgument("--impostor") {
    impostor(pid)
}

/// `--show`: the shell's window with no pair, for the launch-path controls.
let showMode = arguments.contains("--show")

var pair: Pair?
switch adoptShellFd() {
case let .success(fd):
    let cloexec = fcntl(fd, F_GETFD) & FD_CLOEXEC != 0
    log("shell adopted its end of the pair fd=\(fd) cloexec=\(cloexec) env_unset=\(getenv("KEEPER_SHELL_FD") == nil) ppid=\(getppid())")
    let shellPair = Pair(fd: fd)
    for op in ["probe.ping", "probe.decide", "probe.secret"] {
        let frame = shellPair.call(op)
        let caller = ((frame?["ok"] as? [String: Any])?["caller"] as? String) ?? "-"
        log("shell call over the pair operation=\(op) answer=\(json(frame)) local=\(caller == "local")")
    }
    for door in ["cli", "mcp"] {
        for op in ["probe.decide", "probe.secret"] {
            log("shell call over wire.sock door=\(door) operation=\(op) answer=\(outcome(wireCall(op, door: door)))")
        }
    }
    log("handler counts after the wire attempts: \(json(shellPair.call("probe.ping")))")
    // posix_spawn without POSIX_SPAWN_CLOEXEC_DEFAULT: the child inherits
    // every descriptor not marked close-on-exec, so only the flag set above
    // keeps the pair out of it (NSTask would close them all regardless).
    let script = "if [ -e /dev/fd/\(fd) ]; then echo fd\(fd)=open; else echo fd\(fd)=closed; fi; "
        + "echo KEEPER_SHELL_FD=${KEEPER_SHELL_FD-unset}"
    log("a child of the shell checked for the pair child_sees=\(spawnCapture(script))")
    pair = shellPair
case .failure(.unset):
    pair = nil
case let .failure(error):
    log("shell: \(error)")
    exit(2)
}

let app = NSApplication.shared
app.setActivationPolicy(pair == nil && !showMode ? .prohibited : .regular)
let delegate = Delegate(pair: pair)
app.delegate = delegate
app.run()
