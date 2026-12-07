import AppKit

// Contract 10: a run button after each command an agent suggested, where
// the command shows in its terminal. The web sends the commands with the
// tab (`GridTab.commands`); the grid finds them in the viewport's text
// (`CommandLocator`) and draws the buttons (`CommandOverlayView`), placed by
// `GridView+Commands.swift`. A press goes to the web (`command-press`):
// the first one opens the menu of where to run the command, so a stray
// click runs nothing; once the user chose, a click runs it there, and a
// right-click opens the menu again.

/// Where a suggested command shows in the viewport.
struct CommandHit: Equatable {
    /// The command's `index`.
    var index: Int
    /// The row its text ends on (a long command wraps).
    var row: Int
    /// The first cell after its last character.
    var column: Int
}

/// Finds suggested commands in the viewport's text. Pure.
enum CommandLocator {
    /// A wrapped command is followed over at most this many rows.
    static let maxRows = 8

    /// The prompt raum shows a command it runs through the agent's `!`
    /// after (`command_run.rs`, `RUN_PROMPT`). A command after it is that
    /// echo, not the suggestion: it gets no button, which stays on the
    /// reply.
    static let runPrompt = Array("raum$")

    /// Each command's last occurrence on screen, top row first: the reply
    /// that suggested it is the newest text that holds it, but for the echo
    /// of raum running it (after `runPrompt`). A command is
    /// looked for by its first line, runs of blanks matching runs of
    /// blanks; it may wrap onto following rows (and their indent), and it
    /// must stand on its own (`git log` is not in `git logs`). Longer
    /// commands are placed first, and a shorter one is never found inside
    /// the text a longer one took (`git status` in `git status --short`).
    static func locate(_ commands: [GridCommand], rows: [String]) -> [CommandHit] {
        let lines = rows.map(Line.init)
        let needles = commands
            .map { (command: $0, needle: needle(of: $0.text)) }
            .filter { !$0.needle.isEmpty }
            .sorted { a, b in
                a.needle.count != b.needle.count ? a.needle.count > b.needle.count : a.command.index < b.command.index
            }
        var taken: [Int: [Range<Int>]] = [:]
        var hits: [CommandHit] = []
        for (command, needle) in needles {
            guard let spans = lastMatch(of: needle, in: lines, avoiding: taken), let end = spans.last else { continue }
            for span in spans { taken[span.row, default: []].append(span.range) }
            hits.append(CommandHit(index: command.index, row: end.row, column: lines[end.row].column(at: end.range.upperBound)))
        }
        return hits.sorted { a, b in a.row != b.row ? a.row < b.row : a.column < b.column }
    }

    /// What a command is looked for by: its first nonblank line, trimmed,
    /// every run of blanks one space.
    static func needle(of text: String) -> [Character] {
        let line = text.split(separator: "\n").first { !$0.allSatisfy(\.isWhitespace) } ?? ""
        var out: [Character] = []
        for character in line.trimmingCharacters(in: .whitespaces) {
            let blank = character == " " || character == "\t"
            if blank, out.last == " " { continue }
            out.append(blank ? " " : character)
        }
        return out
    }

    /// One viewport row: its characters and the cell each starts at.
    private struct Line {
        let characters: [Character]
        let starts: [Int]
        /// Cells the text takes.
        let width: Int
        /// Past the last nonblank character.
        let end: Int

        init(_ text: String) {
            var characters: [Character] = []
            var starts: [Int] = []
            var cell = 0
            for character in text {
                characters.append(character == "\t" ? " " : character)
                starts.append(cell)
                cell += TerminalLinks.cellWidth(character)
            }
            self.characters = characters
            self.starts = starts
            width = cell
            end = (characters.lastIndex { $0 != " " } ?? -1) + 1
        }

        /// The cell the character at `index` starts at; past the end, the
        /// cell after the text.
        func column(at index: Int) -> Int { index < starts.count ? starts[index] : width }

        /// The first nonblank character.
        var indent: Int { characters.firstIndex { $0 != " " } ?? end }
    }

    private typealias Span = (row: Int, range: Range<Int>)

    /// The last place `needle` starts at that `taken` does not overlap.
    private static func lastMatch(of needle: [Character], in lines: [Line], avoiding taken: [Int: [Range<Int>]]) -> [Span]? {
        for row in lines.indices.reversed() {
            let line = lines[row]
            for start in stride(from: line.end - 1, through: 0, by: -1)
                where line.characters[start] == needle[0] && standsAlone(before: start, in: line)
                && !afterRunPrompt(row: row, start: start, in: lines)
            {
                guard let spans = match(needle, row: row, start: start, in: lines) else { continue }
                let free = spans.allSatisfy { span in
                    !(taken[span.row]?.contains { $0.overlaps(span.range) } ?? false)
                }
                if free { return spans }
            }
        }
        return nil
    }

    /// The spans `needle` covers from `start` of `row` on, nil if it is not
    /// there. A row whose text runs out mid-command goes on on the next.
    private static func match(_ needle: [Character], row first: Int, start: Int, in lines: [Line]) -> [Span]? {
        var spans: [Span] = []
        var row = first
        var from = start
        var at = start
        var next = 0
        while true {
            let line = lines[row]
            while next < needle.count, at < line.end {
                if needle[next] == " " {
                    guard line.characters[at] == " " else { return nil }
                    while at < line.end, line.characters[at] == " " { at += 1 }
                } else {
                    guard line.characters[at] == needle[next] else { return nil }
                    at += 1
                }
                next += 1
            }
            if next == needle.count {
                guard standsAlone(after: at, in: line) else { return nil }
                spans.append((row, from ..< at))
                return spans
            }
            // The text ran out mid-command: it wrapped.
            guard at > from, row + 1 < lines.count, spans.count + 1 < maxRows else { return nil }
            spans.append((row, from ..< at))
            while next < needle.count, needle[next] == " " { next += 1 }
            row += 1
            from = lines[row].indent
            at = from
            guard at < lines[row].end else { return nil }
        }
    }

    /// Whether what is before `start` on its row ends with `runPrompt`; for
    /// a command that starts its row, the row before (a narrow pane wraps
    /// after the prompt).
    private static func afterRunPrompt(row: Int, start: Int, in lines: [Line]) -> Bool {
        var lead = lines[row].characters[..<start].reversed().drop { $0 == " " }
        if lead.isEmpty, row > 0 {
            let previous = lines[row - 1]
            lead = previous.characters[..<previous.end].reversed().drop { $0 == " " }
        }
        guard lead.starts(with: runPrompt.reversed()) else { return false }
        // The prompt stands on its own: not `myraum$`.
        return lead.dropFirst(runPrompt.count).first.map { !joins($0) } ?? true
    }

    /// Characters that continue a word, a path or a flag.
    private static func joins(_ character: Character) -> Bool {
        character.isLetter || character.isNumber || "_-/.=".contains(character)
    }

    private static func standsAlone(before index: Int, in line: Line) -> Bool {
        index == 0 || !joins(line.characters[index - 1])
    }

    /// A full stop after the command ends a sentence, not a file name.
    private static func standsAlone(after index: Int, in line: Line) -> Bool {
        guard index < line.end else { return true }
        let character = line.characters[index]
        if character == "." {
            return index + 1 >= line.end || !joins(line.characters[index + 1])
        }
        return !joins(character)
    }
}

/// The run buttons over a pane's terminal, one after each suggested command
/// found on screen. Clicks anywhere else go to the terminal underneath.
@MainActor
final class CommandOverlayView: GridBaseView {
    /// A button was pressed: its command's `index`, whether it was a
    /// right-click (for the menu), and the button.
    var onPress: ((Int, Bool, GlyphButton) -> Void)?
    private var buttons: [GlyphButton] = []
    private var drawn: Drawn?

    /// What the buttons were drawn for, to skip a scan that changed nothing.
    private struct Drawn: Equatable {
        var hits: [CommandHit]
        var commands: [GridCommand]
        var cell: CGSize
        var size: CGSize
        var palette: GridPalette?
    }

    /// The buttons on screen, by command index (inspection for tests).
    var buttonFrames: [Int: CGRect] {
        var frames: [Int: CGRect] = [:]
        for (hit, button) in zip(drawn?.hits ?? [], buttons) where !button.isHidden {
            frames[hit.index] = button.frame
        }
        return frames
    }

    /// The button of a command (inspection for tests).
    func button(for index: Int) -> GlyphButton? {
        for (hit, button) in zip(drawn?.hits ?? [], buttons) where hit.index == index && !button.isHidden {
            return button
        }
        return nil
    }

    func clear() {
        guard drawn != nil else { return }
        drawn = nil
        for button in buttons { button.isHidden = true }
    }

    /// Put a button after each of `hits`; `cell` is a terminal cell's size in
    /// points.
    func show(_ hits: [CommandHit], commands: [GridCommand], cell: CGSize, palette: GridPalette?) {
        let next = Drawn(hits: hits, commands: commands, cell: cell, size: bounds.size, palette: palette)
        guard next != drawn else { return }
        drawn = next
        while buttons.count < hits.count {
            let button = GlyphButton(glyph: .terminal, cornerRadius: 4)
            button.layer?.borderWidth = 1
            button.isHidden = true
            addSubview(button)
            buttons.append(button)
        }
        for (slot, button) in buttons.enumerated() {
            guard slot < hits.count,
                  let command = commands.first(where: { $0.index == hits[slot].index }),
                  let frame = Self.frame(for: hits[slot], cell: cell, in: bounds.size)
            else {
                button.isHidden = true
                continue
            }
            let index = command.index
            button.onPress = { [weak self, weak button] in
                guard let self, let button else { return }
                onPress?(index, false, button)
            }
            button.onSecondaryPress = { [weak self, weak button] in
                guard let self, let button else { return }
                onPress?(index, true, button)
            }
            button.frame = frame
            button.glyphSize = (frame.height * 0.62).rounded()
            style(button, command, palette)
            button.isHidden = false
        }
    }

    private func style(_ button: GlyphButton, _ command: GridCommand, _ palette: GridPalette?) {
        if let run = command.run {
            button.name = "\(run) — right-click to choose where"
            button.setAccessibilityLabel("\(run): \(command.text)")
        } else {
            button.name = "Run…"
            button.setAccessibilityLabel("Run \(command.text)…")
        }
        guard let palette else { return }
        let base = palette.pane
        // Pressed while its menu is open: the hover look, held.
        button.colors = ButtonColors(
            glyph: command.open ? palette.headerText : palette.headerTextMuted,
            hoverGlyph: palette.headerText,
            hoverBackground: palette.tabActive.over(base),
            background: (command.open ? palette.tabActive : palette.tabIdle).over(base)
        )
        button.layer?.borderColor = palette.headerText.withAlpha(command.open ? 0.28 : 0.14).cgColor
        button.transitionDuration = palette.motion.controls.duration
    }

    /// A button's frame: one cell after the command's text, centered on its
    /// row, kept inside the terminal; nil when its row is not.
    nonisolated static func frame(for hit: CommandHit, cell: CGSize, in size: CGSize) -> CGRect? {
        guard cell.width > 0, cell.height > 0 else { return nil }
        let height = max(12, min(cell.height - 2, 20)).rounded()
        let width = height + 6
        let x = min(CGFloat(TerminalPadding.x) + CGFloat(hit.column + 1) * cell.width, size.width - width - 4)
        let y = CGFloat(hit.row) * cell.height + (cell.height - height) / 2
        guard x >= 0, y >= 0, y + height <= size.height else { return nil }
        return CGRect(x: x.rounded(), y: y.rounded(), width: width, height: height)
    }

    /// Only the buttons take the pointer.
    override func hitTest(_ point: NSPoint) -> NSView? {
        let hit = super.hitTest(point)
        return hit === self ? nil : hit
    }
}
