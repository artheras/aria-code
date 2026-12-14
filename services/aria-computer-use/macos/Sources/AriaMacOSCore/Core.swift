import Foundation

public struct RectPoints: Codable, Equatable, Sendable {
    public let x: Double
    public let y: Double
    public let width: Double
    public let height: Double

    public init(x: Double, y: Double, width: Double, height: Double) {
        self.x = x
        self.y = y
        self.width = width
        self.height = height
    }
}

public struct Point2D: Codable, Equatable, Sendable {
    public let x: Double
    public let y: Double

    public init(x: Double, y: Double) {
        self.x = x
        self.y = y
    }
}

/// Normalize logical screen coordinates (points) into [0, 1000] space for model consumption.
public func normalizePoint(point: Point2D, screen: RectPoints) -> Point2D {
    guard screen.width > 0, screen.height > 0 else {
        return Point2D(x: 0, y: 0)
    }
    let nx = ((point.x - screen.x) / screen.width) * 1000.0
    let ny = ((point.y - screen.y) / screen.height) * 1000.0
    return Point2D(
        x: min(1000.0, max(0.0, (nx * 100.0).rounded() / 100.0)),
        y: min(1000.0, max(0.0, (ny * 100.0).rounded() / 100.0))
    )
}

/// Convert [0, 1000] normalized coordinates back into macOS logical screen points.
public func denormalizePoint(normalized: Point2D, screen: RectPoints) -> Point2D {
    let clampedX = min(1000.0, max(0.0, normalized.x))
    let clampedY = min(1000.0, max(0.0, normalized.y))
    return Point2D(
        x: screen.x + (clampedX / 1000.0) * screen.width,
        y: screen.y + (clampedY / 1000.0) * screen.height
    )
}

/// Compute the centered floating capsule rect right below the MacBook Notch / menu bar.
public func notchCapsuleRect(
    screenFrame: RectPoints,
    safeTopInset: Double,
    capsuleWidth: Double = 320.0,
    capsuleHeight: Double = 44.0
) -> RectPoints {
    let topMargin = safeTopInset > 0 ? safeTopInset + 4.0 : 28.0
    let x = screenFrame.x + (screenFrame.width - capsuleWidth) / 2.0
    let y = screenFrame.y + screenFrame.height - topMargin - capsuleHeight
    return RectPoints(x: x, y: y, width: capsuleWidth, height: capsuleHeight)
}

public enum HudCommand: Equatable, Sendable {
    case status(title: String, detail: String, state: String)
    case confirm(id: String, prompt: String)
    case hide
    case quit

    public static func parse(jsonLine: String) -> HudCommand? {
        guard let data = jsonLine.data(using: .utf8),
              let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let op = obj["op"] as? String else {
            return nil
        }
        switch op {
        case "status":
            let title = (obj["title"] as? String) ?? "Aria Computer Use"
            let detail = (obj["detail"] as? String) ?? ""
            let state = (obj["state"] as? String) ?? "running"
            return .status(title: title, detail: detail, state: state)
        case "confirm":
            let id = (obj["id"] as? String) ?? UUID().uuidString
            let prompt = (obj["prompt"] as? String) ?? "Allow action?"
            return .confirm(id: id, prompt: prompt)
        case "hide":
            return .hide
        case "quit":
            return .quit
        default:
            return nil
        }
    }
}

/// Map common key names to macOS virtual key codes (HIToolbox/Events.h).
public func macVirtualKeyCode(for name: String) -> UInt16? {
    switch name.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
    case "return", "enter": return 36
    case "tab": return 48
    case "space": return 49
    case "delete", "backspace": return 51
    case "escape", "esc": return 53
    case "left", "arrowleft": return 123
    case "right", "arrowright": return 124
    case "down", "arrowdown": return 125
    case "up", "arrowup": return 126
    case "a": return 0
    case "s": return 1
    case "d": return 2
    case "f": return 3
    case "c": return 8
    case "v": return 9
    case "w": return 13
    case "r": return 15
    case "t": return 17
    case "z": return 6
    case "x": return 7
    default: return nil
    }
}

/// Interpolate smooth points along a drag segment (excluding start, including end).
public func interpolateDragPoints(from: Point2D, to: Point2D, steps: Int = 8) -> [Point2D] {
    let n = max(1, min(64, steps))
    return (1...n).map { i in
        let t = Double(i) / Double(n)
        return Point2D(
            x: from.x + (to.x - from.x) * t,
            y: from.y + (to.y - from.y) * t
        )
    }
}
