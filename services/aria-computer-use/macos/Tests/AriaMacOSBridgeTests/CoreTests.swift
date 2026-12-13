import XCTest
@testable import AriaMacOSCore

final class CoreTests: XCTestCase {
    func testNormalizeAndDenormalizeRoundTrip() {
        let screen = RectPoints(x: 0, y: 0, width: 1512, height: 982)
        let norm = normalizePoint(point: Point2D(x: 756, y: 491), screen: screen)
        XCTAssertEqual(norm, Point2D(x: 500, y: 500))
        let back = denormalizePoint(normalized: norm, screen: screen)
        XCTAssertEqual(back.x, 756, accuracy: 0.01)
        XCTAssertEqual(back.y, 491, accuracy: 0.01)
    }

    func testNotchCapsuleRectCentersBelowSafeArea() {
        let frame = RectPoints(x: 0, y: 0, width: 1512, height: 982)
        let rect = notchCapsuleRect(screenFrame: frame, safeTopInset: 32)
        XCTAssertEqual(rect.x, (1512 - 320) / 2.0, accuracy: 0.01)
        XCTAssertEqual(rect.y, 982 - 36 - 44, accuracy: 0.01)
    }

    func testHudCommandParsesStatusConfirmAndHide() {
        XCTAssertEqual(
            HudCommand.parse(jsonLine: #"{"op":"status","title":"Aria","detail":"Click Submit","state":"running"}"#),
            .status(title: "Aria", detail: "Click Submit", state: "running")
        )
        XCTAssertEqual(
            HudCommand.parse(jsonLine: #"{"op":"confirm","id":"c1","prompt":"Delete file?"}"#),
            .confirm(id: "c1", prompt: "Delete file?")
        )
        XCTAssertEqual(HudCommand.parse(jsonLine: #"{"op":"hide"}"#), .hide)
        XCTAssertNil(HudCommand.parse(jsonLine: "not json"))
    }

    func testVirtualKeyCodeLookup() {
        XCTAssertEqual(macVirtualKeyCode(for: "Return"), 36)
        XCTAssertEqual(macVirtualKeyCode(for: "esc"), 53)
        XCTAssertNil(macVirtualKeyCode(for: "unknown_key"))
    }
}
