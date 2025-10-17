import XCTest
import SwiftTreeSitter
import TreeSitterLoxish

final class TreeSitterLoxishTests: XCTestCase {
    func testCanLoadGrammar() throws {
        let parser = Parser()
        let language = Language(language: tree_sitter_loxish())
        XCTAssertNoThrow(try parser.setLanguage(language),
                         "Error loading Loxish grammar")
    }
}
