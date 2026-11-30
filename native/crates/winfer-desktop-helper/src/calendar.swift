// The macOS calendar through EventKit, read only, in the desktop helper (`macos.rs`), so the
// Calendars permission is the helper's and not winfer's (whose shells and agents would inherit
// it). Access is asked for only on first use.

import EventKit
import Foundation

public typealias WfCalAccessCallback = @convention(c) (UnsafeMutableRawPointer?, Bool) -> Void
public typealias WfCalEventsCallback = @convention(c) (UnsafeMutableRawPointer?, UnsafePointer<CChar>) -> Void

private let lock = NSLock()
private var shared: EKEventStore?

private func store() -> EKEventStore {
    lock.lock()
    defer { lock.unlock() }
    if let s = shared { return s }
    let s = EKEventStore()
    shared = s
    return s
}

/// 0 not asked yet, 1 may read, 2 denied (or write only), 3 can't be asked: this build has no
/// usage text in its Info.plist, and asking without one ends the process.
@_cdecl("wf_cal_status")
public func wfCalStatus() -> Int32 {
    let status = EKEventStore.authorizationStatus(for: .event)
    // 3 is "authorized" before macOS 14 and "full access" since.
    switch status.rawValue {
    case 0:
        var key = "NSCalendarsUsageDescription"
        if #available(macOS 14.0, *) { key = "NSCalendarsFullAccessUsageDescription" }
        return Bundle.main.object(forInfoDictionaryKey: key) == nil ? 3 : 0
    case 3: return 1
    default: return 2
    }
}

/// Shows the system's prompt (when not asked yet); calls back once, on any thread.
@_cdecl("wf_cal_request")
public func wfCalRequest(_ ctx: UnsafeMutableRawPointer?, _ cb: @escaping WfCalAccessCallback) {
    let asking = store()
    let done: (Bool, Error?) -> Void = { granted, _ in
        // A store made before the grant sees nothing.
        lock.lock()
        shared = nil
        lock.unlock()
        // Held until the answer: a released store drops its request.
        withExtendedLifetime(asking) { cb(ctx, granted) }
    }
    if #available(macOS 14.0, *) {
        asking.requestFullAccessToEvents(completion: done)
    } else {
        asking.requestAccess(to: .event, completion: done)
    }
}

/// The events overlapping `from`…`to` (Unix milliseconds) as a JSON array; calls back before it
/// returns. Blocks: not for the main thread.
@_cdecl("wf_cal_events")
public func wfCalEvents(_ from: Int64, _ to: Int64, _ ctx: UnsafeMutableRawPointer?, _ cb: WfCalEventsCallback) {
    let s = store()
    let predicate = s.predicateForEvents(
        withStart: Date(timeIntervalSince1970: Double(from) / 1000), end: Date(timeIntervalSince1970: Double(to) / 1000), calendars: nil)
    let events: [[String: Any]] = s.events(matching: predicate).prefix(2000).map { e in
        [
            "id": e.calendarItemIdentifier,
            "title": e.title ?? "",
            "start": Int64((e.startDate?.timeIntervalSince1970 ?? 0) * 1000),
            "end": Int64((e.endDate?.timeIntervalSince1970 ?? 0) * 1000),
            "allDay": e.isAllDay,
            "calendar": e.calendar?.title ?? "",
            "location": e.location ?? "",
            "notes": String((e.notes ?? "").prefix(1000)),
            "canceled": e.status == .canceled,
            "declined": e.attendees?.contains { $0.isCurrentUser && $0.participantStatus == .declined } ?? false,
        ]
    }
    let data = (try? JSONSerialization.data(withJSONObject: events)) ?? Data("[]".utf8)
    String(decoding: data, as: UTF8.self).withCString { cb(ctx, $0) }
}
