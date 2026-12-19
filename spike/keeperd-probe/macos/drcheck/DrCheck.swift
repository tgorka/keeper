// Spike D2.1, the macOS fallback evaluated (audit I6): a daemon checks the peer
// of a Unix socket against a designated requirement through its audit token
// (LOCAL_PEERTOKEN), plus the hardened-runtime flag of its signature, and
// refuses a peer whose entitlements carry an injection exemption. Flags are
// read from the static signature, not the running process's dynamic status:
// `lv_static_flag` is CS_REQUIRE_LV as signed (`--options library`); library
// validation is in force at run time through the hardened runtime unless an
// exemption entitlement switches it off, which the verdict refuses.
// Throwaway; nothing ships.
//
//   drcheck server <socket> <requirement>   accept peers, print the verdict per peer
//   drcheck client <socket>                 connect, wait for the verdict, print it
import Foundation
import Security

let SOL_LOCAL_: Int32 = 0
let LOCAL_PEERTOKEN_: Int32 = 0x006
let CS_RUNTIME: UInt32 = 0x10000
let CS_REQUIRE_LV: UInt32 = 0x2000
/// Entitlements that reopen the hardened runtime to injection or a debugger.
let EXEMPTIONS = [
    "com.apple.security.cs.disable-library-validation",
    "com.apple.security.cs.allow-dyld-environment-variables",
    "com.apple.security.get-task-allow",
]

func sockaddr(_ path: String) -> sockaddr_un {
    var addr = sockaddr_un()
    addr.sun_family = sa_family_t(AF_UNIX)
    withUnsafeMutableBytes(of: &addr.sun_path) { buf in
        path.utf8CString.withUnsafeBytes { src in buf.copyMemory(from: src) }
    }
    return addr
}

func verdict(_ fd: Int32, _ requirement: String) -> String {
    var token = audit_token_t()
    var len = socklen_t(MemoryLayout<audit_token_t>.size)
    guard getsockopt(fd, SOL_LOCAL_, LOCAL_PEERTOKEN_, &token, &len) == 0 else {
        return "no audit token errno=\(errno)"
    }
    let pid = audit_token_to_pid(token)
    let data = withUnsafeBytes(of: &token) { Data($0) }
    var code: SecCode?
    let attrs = [kSecGuestAttributeAudit: data] as CFDictionary
    var st = SecCodeCopyGuestWithAttributes(nil, attrs, [], &code)
    guard st == errSecSuccess, let code else { return "pid=\(pid) no guest code status=\(st)" }
    var req: SecRequirement?
    st = SecRequirementCreateWithString(requirement as CFString, [], &req)
    guard st == errSecSuccess, let req else { return "bad requirement status=\(st)" }
    let valid = SecCodeCheckValidity(code, [], req)
    var info: CFDictionary?
    var flags: UInt32 = 0
    var ident = "?"
    var team = "-"
    var entitlements: [String: Any] = [:]
    var stat: SecStaticCode?
    // Requirement information carries the entitlements dictionary.
    let wanted = SecCSFlags(rawValue: kSecCSSigningInformation | kSecCSRequirementInformation)
    if SecCodeCopyStaticCode(code, [], &stat) == errSecSuccess, let stat,
       SecCodeCopySigningInformation(stat, wanted, &info) == errSecSuccess,
       let dict = info as? [String: Any] {
        flags = (dict[kSecCodeInfoFlags as String] as? NSNumber)?.uint32Value ?? 0
        ident = dict[kSecCodeInfoIdentifier as String] as? String ?? "?"
        team = dict[kSecCodeInfoTeamIdentifier as String] as? String ?? "-"
        entitlements = dict[kSecCodeInfoEntitlementsDict as String] as? [String: Any] ?? [:]
    }
    let exempt = EXEMPTIONS.filter { (entitlements[$0] as? Bool) == true }
    let runtime = flags & CS_RUNTIME != 0
    let lv = flags & CS_REQUIRE_LV != 0
    let accepted = valid == errSecSuccess && runtime && exempt.isEmpty
    let teamShown = team == "-" ? "none" : "<team>"
    let exemptShown = exempt.isEmpty ? "none" : exempt.joined(separator: ",")
    return "pid=\(pid) identifier=\(ident) team=\(teamShown) requirement_status=\(valid) " +
        "runtime=\(runtime) lv_static_flag=\(lv) exemptions=\(exemptShown) " +
        "verdict=\(accepted ? "LOCAL" : "REFUSED")"
}

let args = CommandLine.arguments
let usage = "usage: drcheck server <socket> <requirement> | drcheck client <socket>"
guard args.count >= 3 else { print(usage); exit(2) }
if args[1] == "server" && args.count < 4 { print(usage); exit(2) }
let path = args[2]
let fd = socket(AF_UNIX, SOCK_STREAM, 0)
var addr = sockaddr(path)
let size = socklen_t(MemoryLayout<sockaddr_un>.size)
if args[1] == "server" {
    unlink(path)
    let bound = withUnsafePointer(to: &addr) { $0.withMemoryRebound(to: Darwin.sockaddr.self, capacity: 1) { bind(fd, $0, size) } }
    guard fd >= 0, bound == 0, listen(fd, 8) == 0 else {
        print("drcheck server: socket/bind/listen failed errno=\(errno)")
        exit(1)
    }
    print("drcheck server listening requirement=\(args[3].replacingOccurrences(of: #""[0-9A-Z]{10}""#, with: "\"<team>\"", options: .regularExpression))")
    fflush(stdout)
    while true {
        let peer = accept(fd, nil, nil)
        if peer < 0 { continue }
        let line = verdict(peer, args[3])
        print(line); fflush(stdout)
        _ = line.withCString { write(peer, $0, strlen($0)) }
        close(peer)
    }
} else {
    let ok = withUnsafePointer(to: &addr) { $0.withMemoryRebound(to: Darwin.sockaddr.self, capacity: 1) { connect(fd, $0, size) } }
    guard ok == 0 else { print("connect failed errno=\(errno)"); exit(1) }
    var buf = [UInt8](repeating: 0, count: 1024)
    let n = read(fd, &buf, buf.count)
    print(String(decoding: buf.prefix(max(n, 0)), as: UTF8.self))
}
