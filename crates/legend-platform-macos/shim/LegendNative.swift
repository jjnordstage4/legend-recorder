// Native macOS helper layer written in Swift.
//
// Swift owns the Security-framework Keychain calls and the ProcessInfo,
// CoreGraphics, and activity-scheduling APIs behind Legend's live stream keys
// and low-impact recording mode. The capture/encode pipeline stays in
// Objective-C (`LegendMac.m`) because it is built around C callbacks.
//
// C ABI notes:
// - Strings returned to Rust are malloc'd and freed with legend_string_free.
// - Keychain functions return 0 on success or a negative OSStatus.
// - This file is compiled into a static library by build.rs, so every entry
//   point uses @_cdecl and keeps the C prototypes in LegendMac.h in sync.

import CoreGraphics
import Foundation
import Security

// MARK: - C string helpers

private func legendString(_ pointer: UnsafePointer<CChar>?) -> String? {
    guard let pointer = pointer else {
        return nil
    }
    return String(validatingUTF8: pointer)
}

// MARK: - Keychain (Security framework)

private func legendKeychainQuery(service: String, account: String) -> [String: Any] {
    return [
        kSecClass as String: kSecClassGenericPassword,
        kSecAttrService as String: service,
        kSecAttrAccount as String: account,
    ]
}

@_cdecl("legend_keychain_set")
public func legendKeychainSet(_ servicePointer: UnsafePointer<CChar>?,
                              _ accountPointer: UnsafePointer<CChar>?,
                              _ secretPointer: UnsafePointer<CChar>?) -> Int32 {
    guard let service = legendString(servicePointer),
          let account = legendString(accountPointer),
          let secretPointer = secretPointer else {
        return -1
    }
    let data = Data(bytes: secretPointer, count: strlen(secretPointer))
    let query = legendKeychainQuery(service: service, account: account)
    let update: [String: Any] = [kSecValueData as String: data]
    // Update first so an existing key is replaced in place under the same
    // item and access record; add only when no item exists yet.
    var status = SecItemUpdate(query as CFDictionary, update as CFDictionary)
    if status == errSecItemNotFound {
        var add = query
        add[kSecValueData as String] = data
        add[kSecAttrLabel as String] = "Legend Live stream key"
        add[kSecAttrDescription as String] = "Legend Live stream key"
        add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlock
        status = SecItemAdd(add as CFDictionary, nil)
    }
    return status == errSecSuccess ? 0 : Int32(status)
}

@_cdecl("legend_keychain_get")
public func legendKeychainGet(_ servicePointer: UnsafePointer<CChar>?,
                              _ accountPointer: UnsafePointer<CChar>?,
                              _ found: UnsafeMutablePointer<Int32>?) -> UnsafeMutablePointer<CChar>? {
    if let found = found {
        found.pointee = 0
    }
    guard let service = legendString(servicePointer),
          let account = legendString(accountPointer) else {
        return nil
    }
    var query = legendKeychainQuery(service: service, account: account)
    query[kSecReturnData as String] = true
    query[kSecMatchLimit as String] = kSecMatchLimitOne
    var result: CFTypeRef?
    let status = SecItemCopyMatching(query as CFDictionary, &result)
    guard status == errSecSuccess, let data = result as? Data else {
        return nil
    }
    let length = data.count
    guard let copy = malloc(length + 1)?.assumingMemoryBound(to: CChar.self) else {
        return nil
    }
    if length > 0 {
        data.copyBytes(
            to: UnsafeMutableRawPointer(copy).assumingMemoryBound(to: UInt8.self),
            count: length
        )
    }
    copy[length] = 0
    if let found = found {
        found.pointee = 1
    }
    return copy
}

@_cdecl("legend_keychain_delete")
public func legendKeychainDelete(_ servicePointer: UnsafePointer<CChar>?,
                                 _ accountPointer: UnsafePointer<CChar>?) -> Int32 {
    guard let service = legendString(servicePointer),
          let account = legendString(accountPointer) else {
        return -1
    }
    let query = legendKeychainQuery(service: service, account: account)
    let status = SecItemDelete(query as CFDictionary)
    return (status == errSecSuccess || status == errSecItemNotFound) ? 0 : Int32(status)
}

// MARK: - Recording activity and system performance

private let legendActivityLock = NSLock()
private var legendActivityToken: NSObjectProtocol?
private var legendActivityName = "none"

@_cdecl("legend_begin_recording_activity")
public func legendBeginRecordingActivity(_ lowImpact: Int32) -> Int32 {
    // Balanced recording asks for user-initiated service so capture stays
    // smooth. Low-impact recording asks for background-friendly scheduling
    // so other apps keep priority. Both keep the Mac awake during recording.
    let options: ProcessInfo.ActivityOptions = lowImpact != 0
        ? [.background, .idleSystemSleepDisabled]
        : [.userInitiated, .idleSystemSleepDisabled]
    let reason = lowImpact != 0
        ? "Legend low-impact recording"
        : "Legend recording"
    let token = ProcessInfo.processInfo.beginActivity(options: options, reason: reason)

    legendActivityLock.lock()
    let previous = legendActivityToken
    legendActivityToken = token
    legendActivityName = lowImpact != 0 ? "low_impact" : "balanced"
    legendActivityLock.unlock()

    if let previous = previous {
        ProcessInfo.processInfo.endActivity(previous)
    }
    return 0
}

@_cdecl("legend_end_recording_activity")
public func legendEndRecordingActivity() {
    legendActivityLock.lock()
    let token = legendActivityToken
    legendActivityToken = nil
    legendActivityName = "none"
    legendActivityLock.unlock()
    if let token = token {
        ProcessInfo.processInfo.endActivity(token)
    }
}

@_cdecl("legend_performance_json")
public func legendPerformanceJSON() -> UnsafeMutablePointer<CChar>? {
    let process = ProcessInfo.processInfo

    let thermal: String
    switch process.thermalState {
    case .nominal:
        thermal = "nominal"
    case .fair:
        thermal = "fair"
    case .serious:
        thermal = "serious"
    case .critical:
        thermal = "critical"
    @unknown default:
        thermal = "unknown"
    }

    legendActivityLock.lock()
    let activity = legendActivityName
    legendActivityLock.unlock()

    var info: [String: Any] = [
        "native_layer": "swift",
        "thermal_state": thermal,
        "low_power_mode": process.isLowPowerModeEnabled,
        "processor_count": process.processorCount,
        "active_processor_count": process.activeProcessorCount,
        "physical_memory_bytes": process.physicalMemory,
        "recording_activity": activity,
    ]

    let display = CGMainDisplayID()
    info["display_pixel_width"] = CGDisplayPixelsWide(display)
    info["display_pixel_height"] = CGDisplayPixelsHigh(display)
    info["display_refresh_hz"] = CGDisplayCopyDisplayMode(display)?.refreshRate ?? 0.0

    guard let data = try? JSONSerialization.data(withJSONObject: info, options: []),
          let json = String(data: data, encoding: .utf8) else {
        return nil
    }
    return strdup(json)
}
