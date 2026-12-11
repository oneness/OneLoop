//! Markdown as the terminal shows it.
//!
//! A model writes a table tight — one space either side of every cell — so its
//! columns do not line up and a wide cell pushes the rest of the row across the
//! screen. Only whitespace changes here: every cell keeps its text, the table
//! keeps its columns, and the delimiter row keeps the alignment it declared. The
//! transcript is left alone; this is a rendering, not a rewrite, so what the
//! model reads back next turn is still what it wrote.

use unicode_width::UnicodeWidthStr;

/// The narrowest column: wide enough that its delimiter cell holds `:-:` and
/// still reads as one column.
const MIN_WIDTH: usize = 3;

/// Pads every cell of every markdown table in `text` to one width per column.
///
/// A table is a header row, a delimiter row that agrees with it, and the rows
/// after it. Two things are left exactly as written: a table inside a fenced
/// block, because there it is sample text, and a table whose rows disagree on
/// how many cells they hold or on the pipes at their outer edges, because
/// padding one of those would mean choosing a shape the model did not.
pub fn align_tables(text: &str) -> String {
    let source: Vec<&str> = text.split('\n').collect();
    let mut aligned: Vec<String> = Vec::with_capacity(source.len());
    let mut fence: Option<&str> = None;
    let mut index = 0;

    while let Some(line) = source.get(index).copied() {
        let marker = fence_marker(line);
        match (fence, marker) {
            // Inside a fence, only the matching marker closes it: a `~~~` line
            // inside a backtick block is part of what that block shows.
            (Some(open), _) => {
                if marker == Some(open) {
                    fence = None;
                }
                aligned.push(line.to_string());
                index += 1;
            }
            (None, Some(open)) => {
                fence = Some(open);
                aligned.push(line.to_string());
                index += 1;
            }
            (None, None) => match table(&source, index) {
                Some(block) => {
                    aligned.extend(block.rendered);
                    index = block.end;
                }
                None => {
                    aligned.push(line.to_string());
                    index += 1;
                }
            },
        }
    }

    aligned.join("\n")
}

/// One table, aligned, and where the first line after it starts.
struct Table {
    rendered: Vec<String>,
    end: usize,
}

/// The table that starts at `start`, or `None` when no table starts there.
fn table(source: &[&str], start: usize) -> Option<Table> {
    let header = row(source.get(start)?)?;
    let delimiter = row(source.get(start + 1)?)?;
    let aligns: Vec<Align> = delimiter
        .iter()
        .map(|cell| Align::of(cell))
        .collect::<Option<_>>()?;
    if header.is_empty() || header.len() != aligns.len() {
        return None;
    }

    // Rows run until a line that is not a row at all. One that is a row of the
    // wrong width would have to be given cells it does not have, and one shaped
    // differently at its edges would have to gain or lose a pipe; either way the
    // table is left as the model wrote it.
    let edges = Edges::of(source[start]);
    let mut body: Vec<Vec<&str>> = Vec::new();
    let mut end = start + 2;
    while let Some(line) = source.get(end).copied() {
        let Some(cells) = row(line) else {
            break;
        };
        if cells.len() != header.len() || Edges::of(line) != edges {
            return None;
        }
        body.push(cells);
        end += 1;
    }

    let widths: Vec<usize> = (0..header.len())
        .map(|column| {
            body.iter()
                .map(|cells| cells[column].width())
                .chain(std::iter::once(header[column].width()))
                .max()
                .unwrap_or(0)
                .max(MIN_WIDTH)
        })
        .collect();

    // The header decides the shape the whole table is written in.
    let mut rendered = Vec::with_capacity(body.len() + 2);
    rendered.push(render(&header, &widths, &aligns, edges));
    rendered.push(rule(&widths, &aligns, edges));
    rendered.extend(
        body.iter()
            .map(|cells| render(cells, &widths, &aligns, edges)),
    );

    Some(Table { rendered, end })
}

/// Whether the table's rows carry pipes at their outer edges — the one thing
/// about a row that is not a cell, and so the one shape kept as written.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Edges {
    leading: bool,
    trailing: bool,
}

impl Edges {
    fn of(line: &str) -> Self {
        let line = line.trim();
        Self {
            leading: line.starts_with('|'),
            trailing: line.ends_with('|') && !escaped(line, line.len().saturating_sub(1)),
        }
    }

    /// One row, built from cells that are already padded.
    fn wrap(self, cells: &[String]) -> String {
        let row = cells.join(" | ");
        match (self.leading, self.trailing) {
            (true, true) => format!("| {row} |"),
            (true, false) => format!("| {row}"),
            (false, true) => format!("{row} |"),
            // Padded cells would otherwise leave the answer's line ending in
            // whitespace, which no table needs.
            (false, false) => row.trim_end().to_string(),
        }
    }
}

/// One row of cells, each padded to its column's width.
fn render(cells: &[&str], widths: &[usize], aligns: &[Align], edges: Edges) -> String {
    let padded: Vec<String> = cells
        .iter()
        .zip(widths)
        .zip(aligns)
        .map(|((cell, width), align)| align.pad(cell, *width))
        .collect();
    edges.wrap(&padded)
}

/// The delimiter row, its colons placed where each column declared them.
fn rule(widths: &[usize], aligns: &[Align], edges: Edges) -> String {
    let cells: Vec<String> = widths
        .iter()
        .zip(aligns)
        .map(|(width, align)| align.rule(*width))
        .collect();
    edges.wrap(&cells)
}

/// One row's cells, trimmed, or `None` when the line holds no pipe and so is not
/// a row at all.
///
/// A pipe escaped with a backslash is text rather than a cell boundary, because
/// `\|` is how a cell holds a pipe.
fn row(line: &str) -> Option<Vec<&str>> {
    let mut cells = Vec::new();
    let mut from = 0;
    let mut found = false;
    for (index, byte) in line.bytes().enumerate() {
        if byte != b'|' || escaped(line, index) {
            continue;
        }
        found = true;
        cells.push(line[from..index].trim());
        from = index + 1;
    }
    if !found {
        return None;
    }
    cells.push(line[from..].trim());

    // A pipe at either end opens or closes the row rather than making an empty
    // cell nobody wrote.
    if line.trim_start().starts_with('|') {
        cells.remove(0);
    }
    if line.trim_end().ends_with('|') && cells.last().is_some_and(|cell| cell.is_empty()) {
        cells.pop();
    }
    Some(cells)
}

/// Whether the byte at `index` is preceded by an odd number of backslashes.
fn escaped(line: &str, index: usize) -> bool {
    line.as_bytes()[..index]
        .iter()
        .rev()
        .take_while(|byte| **byte == b'\\')
        .count()
        % 2
        == 1
}

/// The marker a line opens or closes a fenced block with: three or more
/// backticks or tildes. Which one a line carries is what decides whether it
/// closes the block it sits inside.
fn fence_marker(line: &str) -> Option<&'static str> {
    let marker = line.trim_start();
    ["```", "~~~"]
        .into_iter()
        .find(|fence| marker.starts_with(fence))
}

/// How a column's cells sit in it, as its delimiter cell said.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Align {
    /// `---`: left, the way markdown reads a column that names no alignment.
    Unspecified,
    /// `:--`.
    Left,
    /// `:-:`.
    Center,
    /// `--:`.
    Right,
}

impl Align {
    /// What one delimiter cell means, or `None` when it is not a delimiter cell
    /// at all — and so the line above it was not a header.
    fn of(cell: &str) -> Option<Self> {
        let leading = cell.starts_with(':');
        let trailing = cell.ends_with(':');
        let dashes = cell.trim_start_matches(':').trim_end_matches(':');
        if dashes.is_empty() || dashes.bytes().any(|byte| byte != b'-') {
            return None;
        }
        Some(match (leading, trailing) {
            (true, true) => Self::Center,
            (true, false) => Self::Left,
            (false, true) => Self::Right,
            (false, false) => Self::Unspecified,
        })
    }

    /// Whether the column's colon, and so the space it leaves, sits on the left.
    fn leading(self) -> bool {
        matches!(self, Self::Left | Self::Center)
    }

    /// Whether the column's colon, and so the space it leaves, sits on the right.
    fn trailing(self) -> bool {
        matches!(self, Self::Right | Self::Center)
    }

    /// `cell` padded to `width` on the side the column's alignment leaves empty.
    fn pad(self, cell: &str, width: usize) -> String {
        let slack = width.saturating_sub(cell.width());
        match self {
            Self::Right => format!("{}{cell}", " ".repeat(slack)),
            Self::Center => format!(
                "{}{cell}{}",
                " ".repeat(slack / 2),
                " ".repeat(slack - slack / 2)
            ),
            Self::Unspecified | Self::Left => format!("{cell}{}", " ".repeat(slack)),
        }
    }

    /// The delimiter cell for a column `width` wide.
    fn rule(self, width: usize) -> String {
        let dashes = width - usize::from(self.leading()) - usize::from(self.trailing());
        format!(
            "{}{}{}",
            if self.leading() { ":" } else { "" },
            "-".repeat(dashes),
            if self.trailing() { ":" } else { "" }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The case this exists for: a model's tight table, padded so its columns
    /// line up, with nothing but spaces added.
    #[test]
    fn a_tight_table_is_padded_to_one_width_per_column() {
        let tight = "| Threads | Mean decode rate | Three-run range |\n\
                     |---:|---:|---:|\n\
                     | 8 | 21.58 tok/s | 21.55–21.61 |\n\
                     | 10 | 22.91 tok/s | 22.80–23.06 |\n\
                     | 12 | **23.03 tok/s** | 22.94–23.16 |";

        let aligned = align_tables(tight);

        assert_eq!(
            aligned,
            "| Threads | Mean decode rate | Three-run range |\n\
             | ------: | ---------------: | --------------: |\n\
             |       8 |      21.58 tok/s |     21.55–21.61 |\n\
             |      10 |      22.91 tok/s |     22.80–23.06 |\n\
             |      12 |  **23.03 tok/s** |     22.94–23.16 |"
        );
    }

    /// Every other row in the answer is the model's prose, and it must come back
    /// byte for byte.
    #[test]
    fn the_lines_around_a_table_come_back_untouched() {
        let text = "### Results\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\nthe end";

        assert_eq!(
            align_tables(text),
            "### Results\n\n| a   | b   |\n| --- | --- |\n| 1   | 2   |\n\nthe end"
        );
    }

    /// Aligning is a rendering, so rendering it again changes nothing.
    #[test]
    fn an_aligned_table_is_left_as_it_is() {
        let text = "| Threads | Rate |\n|---:|---:|\n| 8 | 21.58 |";

        let once = align_tables(text);

        assert_eq!(align_tables(&once), once);
    }

    /// A column's colons are what the terminal reader sees of its alignment, so
    /// they move with the column's new width.
    #[test]
    fn each_column_keeps_the_alignment_its_delimiter_declared() {
        let text = "| a | b | c | d |\n|:--|:-:|--:|---|\n| 1234 | 1234 | 1234 | 1234 |";

        assert_eq!(
            align_tables(text),
            "| a    |  b   |    c | d    |\n\
             | :--- | :--: | ---: | ---- |\n\
             | 1234 | 1234 | 1234 | 1234 |"
        );
    }

    /// A delimiter cell needs room for `:-:`; below that the row stops being a
    /// table anyone can read.
    #[test]
    fn a_column_is_never_narrower_than_three_columns_of_the_screen() {
        let text = "| a |\n|---|\n| b |";

        assert_eq!(align_tables(text), "| a   |\n| --- |\n| b   |");
    }

    /// A table shown inside a fence is sample text — often the very table whose
    /// tight form is being demonstrated.
    #[test]
    fn a_table_inside_a_fence_is_left_alone() {
        let text = "```md\n| a | b |\n|---|---|\n| 1 | 2 |\n```";

        assert_eq!(align_tables(text), text);
    }

    /// A `~~~` block inside a backtick block does not close it, so its table
    /// stays sample text too.
    #[test]
    fn a_fence_is_closed_only_by_its_own_marker() {
        let text = "```\n~~~\n| a | b |\n|---|---|\n~~~\n```";

        assert_eq!(align_tables(text), text);
    }

    /// Padding a table whose rows disagree on width would mean inventing cells,
    /// so it is handed back as written rather than half-aligned.
    #[test]
    fn a_row_of_the_wrong_width_leaves_the_whole_table_as_written() {
        let text = "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 |";

        assert_eq!(align_tables(text), text);
    }

    /// A row of the wrong width is not the only shape a table can disagree on:
    /// a row written with different outer pipes would have to gain or lose one,
    /// which is more than the space this is allowed to add.
    #[test]
    fn a_row_shaped_differently_at_its_edges_leaves_the_table_as_written() {
        let text = "| a | b |\n|---|---|\n1 | 2";

        assert_eq!(align_tables(text), text);
    }

    /// The width decided for one table must not leak into the next, and the
    /// lines between them belong to neither.
    #[test]
    fn two_tables_in_one_answer_are_each_aligned_on_their_own() {
        let text =
            "| a | b |\n|---|---|\n| 1 | 2 |\n\nthen\n\n| text | c |\n|--:|:-:|\n| longer | 9 |";

        assert_eq!(
            align_tables(text),
            "| a   | b   |\n| --- | --- |\n| 1   | 2   |\n\nthen\n\n|   text |  c  |\n| -----: | :-: |\n| longer |  9  |"
        );
    }

    /// A delimiter row of a different width than the header names no table, so
    /// nothing below it is padded either.
    #[test]
    fn a_header_and_delimiter_of_different_widths_are_not_a_table() {
        let text = "| a | b |\n|---|---|---|\n| 1 | 2 |";

        assert_eq!(align_tables(text), text);
    }

    /// The reply this exists to leave alone. No table means not one byte moves:
    /// a pipe in prose, in a shell command, or inside a fence is not a table,
    /// and a sample table shown inside a fence is sample text.
    #[test]
    fn an_answer_with_no_table_comes_back_byte_for_byte() {
        for answer in [
            "Stopped the server and ran the sweep. All 32 ids matched.",
            "run `cat a | grep b` in the shell",
            "run a | b in the shell\nor a | c",
            "$ ps aux | grep oneloop\n$ docker ps | head",
            "```md\n| a | b |\n|---|---|\n| 1 | 2 |\n```",
            "```sh\nawk -F'|' '{print $2}' f\n```",
            "- src/app.rs\n- src/main.rs",
            "",
        ] {
            assert_eq!(align_tables(answer), answer, "{answer:?}");
        }
    }

    /// The other half of that promise: where a table does start, only its own
    /// lines move, and the answer gains and loses no line.
    #[test]
    fn only_the_lines_of_a_table_change() {
        let answer = "Here is the result:\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n\
                      And the trace:\n\n```sh\nls | grep x\n```\n";

        let aligned = align_tables(answer);
        let changed: Vec<&str> = answer
            .lines()
            .zip(aligned.lines())
            .filter(|(was, now)| was != now)
            .map(|(was, _)| was)
            .collect();

        assert_eq!(changed, ["| a | b |", "|---|---|", "| 1 | 2 |"]);
    }

    /// A pipe with a backslash in front of it is cell text, and splitting on it
    /// would silently move the rest of the row into the wrong column.
    #[test]
    fn an_escaped_pipe_stays_inside_its_cell() {
        let text = "| a | b |\n|---|---|\n| x \\| y | 1 |";

        assert_eq!(
            align_tables(text),
            "| a      | b   |\n| ------ | --- |\n| x \\| y | 1   |"
        );
    }

    /// Two prose lines with a pipe in them are not a table: there is no
    /// delimiter row under the first, so nothing is padded.
    #[test]
    fn a_line_without_a_delimiter_row_below_it_is_not_a_table() {
        let text = "run a | b in the shell\nor a | c";

        assert_eq!(align_tables(text), text);
    }

    /// A delimiter row that is only punctuation is not a delimiter row.
    #[test]
    fn a_row_of_colons_is_not_a_delimiter() {
        let text = "| a | b |\n|:|:|\n| 1 | 2 |";

        assert_eq!(align_tables(text), text);
    }

    /// Width is what the terminal draws, not what the bytes cost: a wide
    /// character takes two columns, and an em dash one.
    #[test]
    fn a_wide_character_counts_as_the_columns_it_takes() {
        let text = "| a | b |\n|---|---|\n| 日本 | x |";

        assert_eq!(
            align_tables(text),
            "| a    | b   |\n| ---- | --- |\n| 日本 | x   |"
        );
    }

    /// Rows need no leading or trailing pipe; the padding follows either way.
    #[test]
    fn a_table_without_outside_pipes_is_padded_the_same_way() {
        let text = "a | b\n--- | ---\n1 | 2";

        assert_eq!(align_tables(text), "a   | b\n--- | ---\n1   | 2");
    }

    /// A trailing newline is the answer's, not the table's, and printing must
    /// not gain or lose one.
    #[test]
    fn a_trailing_newline_survives() {
        let text = "| a |\n|---|\n| b |\n";

        assert!(align_tables(text).ends_with("| b   |\n"));
    }
}
