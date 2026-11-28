//! Aligned tables for terminal output.
//!
//! In a narrow terminal a table is narrowed to the terminal width instead of wrapping:
//! long text columns are cut (marked with `…`) so that every row stays on one line.
use std::fmt::Write as _;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::style::Style;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
  Left,
  Right,
}

/// Base color of a column, so that different columns are told apart at a glance: identifiers
/// are cyan, names blue, dates and times magenta, everything else uncolored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
  Default,
  Cyan,
  Blue,
  Magenta,
}

impl Tone {
  fn paint(self, style: Style, text: &str) -> String {
    match self {
      Self::Default => text.to_owned(),
      Self::Cyan => style.bold_cyan(text),
      Self::Blue => style.bold_blue(text),
      Self::Magenta => style.bold_magenta(text),
    }
  }
}

/// Highlight of one cell. Columns are measured on the plain text, before color is added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Emphasis {
  Plain,
  Dim,
  Bold,
  Red,
  Yellow,
  Green,
}

impl Emphasis {
  pub fn paint(self, style: Style, text: &str) -> String {
    match self {
      Self::Plain => text.to_owned(),
      Self::Dim => style.dim(text),
      Self::Bold => style.bold(text),
      Self::Red => style.bold_red(text),
      Self::Yellow => style.bold_yellow(text),
      Self::Green => style.green(text),
    }
  }
}

#[derive(Debug, Clone, Copy)]
pub struct Column {
  pub header: &'static str,
  pub align: Align,
  /// Long free text (a title, a name): the first to give way when the terminal is narrow.
  pub flex: bool,
  /// Color of the column; a cell keeps its own highlight when it has one.
  pub tone: Tone,
}

impl Column {
  pub const fn left(header: &'static str) -> Self {
    Self {
      header,
      align: Align::Left,
      flex: false,
      tone: Tone::Default,
    }
  }

  /// A left-aligned column of long text that may be cut to fit the terminal.
  pub const fn flex(header: &'static str) -> Self {
    Self {
      header,
      align: Align::Left,
      flex: true,
      tone: Tone::Default,
    }
  }

  pub const fn right(header: &'static str) -> Self {
    Self {
      header,
      align: Align::Right,
      flex: false,
      tone: Tone::Default,
    }
  }

  /// Gives the column a base color.
  pub fn tone(mut self, tone: Tone) -> Self {
    self.tone = tone;
    self
  }
}

/// `text` shortened to at most `width` display columns; a cut is marked with `…`.
pub fn truncate(text: &str, width: usize) -> String {
  if text.width() <= width {
    return text.to_owned();
  }
  if width == 0 {
    return String::new();
  }
  let room = width - 1;
  let mut out = String::new();
  let mut used = 0;
  for c in text.chars() {
    let w = c.width().unwrap_or(0);
    if used + w > room {
      break;
    }
    out.push(c);
    used += w;
  }
  out.push('…');
  out
}

/// `text` split into lines of at most `width` display columns. Chinese text may break between
/// any two characters; a Latin word moves to the next line as a whole unless it is longer than
/// a line. Empty lines are kept.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
  let width = width.max(1);
  let mut out = Vec::new();
  for paragraph in text.split('\n') {
    // Pieces: a Latin word, or one other character; `space` tells whether the source had a
    // separator in front of the piece.
    let mut pieces: Vec<(String, bool)> = Vec::new();
    let mut space = false;
    for c in paragraph.chars() {
      if c == ' ' {
        space = !pieces.is_empty();
      } else if c.is_ascii_graphic() && !space {
        match pieces.last_mut() {
          Some((word, _)) if word.chars().all(|c| c.is_ascii_graphic()) => {
            word.push(c);
          }
          _ => pieces.push((c.to_string(), false)),
        }
      } else {
        pieces.push((c.to_string(), space));
        space = false;
      }
    }
    let mut line = String::new();
    let mut used = 0;
    for (piece, space) in pieces {
      let width_of = piece.width();
      if used > 0 && used + usize::from(space) + width_of > width {
        out.push(std::mem::take(&mut line));
        used = 0;
      }
      if used > 0 && space {
        line.push(' ');
        used += 1;
      }
      // A piece longer than a line is cut between its characters.
      for c in piece.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > width {
          out.push(std::mem::take(&mut line));
          used = 0;
        }
        line.push(c);
        used += w;
      }
    }
    out.push(line);
  }
  out
}

/// A note made of parts joined by `；`. When the terminal is too narrow for one line, each
/// part gets its own line (cut to the width), so the note itself never wraps.
pub fn sentence(parts: &[&str], width: Option<usize>) -> Vec<String> {
  let joined = parts.join("；");
  let room = width.map_or(usize::MAX, |w| w.saturating_sub(1).max(1));
  if joined.width() <= room {
    vec![joined]
  } else {
    parts.iter().map(|part| truncate(part, room)).collect()
  }
}

/// Narrow the columns until the whole row fits `limit` display columns. Flexible columns give
/// way first, in proportion to their natural width; if that is not enough (a very narrow
/// terminal) every column is shaved, widest first.
fn fit_widths(columns: &[Column], widths: &mut [usize], limit: usize) {
  let n = widths.len();
  if n == 0 {
    return;
  }
  let gutters = 2 * (n - 1);
  let total = |w: &[usize]| w.iter().sum::<usize>() + gutters;
  if total(widths) <= limit {
    return;
  }
  let flex: Vec<usize> = (0..n).filter(|&i| columns[i].flex).collect();
  if !flex.is_empty() {
    let rest: usize = (0..n)
      .filter(|i| !columns[*i].flex)
      .map(|i| widths[i])
      .sum();
    let budget = limit.saturating_sub(rest + gutters);
    let natural: usize = flex.iter().map(|&i| widths[i]).sum();
    if natural > budget {
      for &i in &flex {
        widths[i] = (budget * widths[i] / natural).max(1);
      }
      // Rounding may leave the group a little too wide: take it from the widest.
      let mut extra = flex
        .iter()
        .map(|&i| widths[i])
        .sum::<usize>()
        .saturating_sub(budget);
      while extra > 0 {
        let widest = flex
          .iter()
          .copied()
          .max_by_key(|i| (widths[*i], usize::MAX - *i));
        match widest {
          Some(i) if widths[i] > 1 => widths[i] -= 1,
          _ => break,
        }
        extra -= 1;
      }
    }
  }
  while total(widths) > limit {
    let widest = (0..n).max_by_key(|i| (widths[*i], usize::MAX - *i));
    match widest {
      Some(i) if widths[i] > 1 => widths[i] -= 1,
      _ => break,
    }
  }
}

#[derive(Debug, Clone)]
pub struct Cell {
  pub text: String,
  pub emphasis: Emphasis,
}

impl Cell {
  pub fn new(text: impl Into<String>) -> Self {
    Self {
      text: text.into(),
      emphasis: Emphasis::Plain,
    }
  }

  pub fn emphasized(text: impl Into<String>, emphasis: Emphasis) -> Self {
    Self {
      text: text.into(),
      emphasis,
    }
  }
}

#[derive(Debug, Default)]
pub struct Table {
  columns: Vec<Column>,
  rows: Vec<Vec<Cell>>,
}

impl Table {
  pub fn new(columns: &[Column]) -> Self {
    Self {
      columns: columns.to_vec(),
      rows: Vec::new(),
    }
  }

  pub fn push(&mut self, row: Vec<Cell>) {
    self.rows.push(row);
  }

  pub fn number_rows(&mut self, header: &'static str, prefix: char) {
    self.columns.insert(0, Column::right(header));
    for (i, row) in self.rows.iter_mut().enumerate() {
      row.insert(0, Cell::emphasized(format!("{prefix}{i}"), Emphasis::Bold));
    }
  }

  pub fn is_empty(&self) -> bool {
    self.rows.is_empty()
  }

  /// Column widths that hold every header and cell in full.
  fn natural_widths(&self) -> Vec<usize> {
    let mut widths: Vec<_> = self.columns.iter().map(|c| c.header.width()).collect();
    for row in &self.rows {
      for (i, cell) in row.iter().enumerate() {
        if let Some(width) = widths.get_mut(i) {
          *width = (*width).max(cell.text.width());
        }
      }
    }
    widths
  }

  /// Whether `render` shows every cell in full at this terminal width.
  pub fn fits(&self, width: usize) -> bool {
    let widths = self.natural_widths();
    widths.iter().sum::<usize>() + 2 * widths.len().saturating_sub(1) < width
  }

  /// A narrow screen can show complete values by stacking fields within each row.
  pub fn render_records(&self, style: Style, width: usize) -> String {
    let room = width.saturating_sub(1).max(2);
    let mut lines = Vec::new();
    for row in &self.rows {
      if !lines.is_empty() {
        lines.push(String::new());
      }
      for (col, cell) in self
        .columns
        .iter()
        .zip(row)
        .filter(|(_, c)| !c.text.is_empty())
      {
        let lead = col.header.width() + 2;
        let inline = lead + 10 <= room;
        let indent = if inline {
          lead
        } else {
          2.min(room.saturating_sub(2))
        };
        let pad = " ".repeat(indent);
        if !inline {
          lines.extend(wrap(col.header, room).iter().map(|s| style.dim(s)));
        }
        for (n, part) in wrap(&cell.text, room - indent).iter().enumerate() {
          let value = match cell.emphasis {
            Emphasis::Plain => col.tone.paint(style, part),
            highlight => highlight.paint(style, part),
          };
          if n == 0 && inline {
            lines.push(format!("{}  {value}", style.dim(col.header)));
          } else {
            lines.push(format!("{pad}{value}"));
          }
        }
      }
    }
    lines.push(String::new());
    lines.join("\n")
  }

  /// Bold header, a rule, then rows whose cells are separated by two spaces. A CJK character
  /// counts as two columns, so Chinese and ASCII text line up in the terminal.
  ///
  /// With `width` (the terminal width) no line is wider than that: long cells are cut.
  pub fn render(&self, style: Style, width: Option<usize>) -> String {
    let last = self.columns.len().saturating_sub(1);
    let mut widths = self.natural_widths();
    if let Some(limit) = width {
      // One column spare: a line that reaches the last column may wrap in some terminals.
      fit_widths(&self.columns, &mut widths, limit.saturating_sub(1).max(1));
    }
    let clip = |i: usize, text: &str| truncate(text, widths[i]);
    // `plain` is measured, `colored` is printed; both describe the same text. The last
    // column gets no trailing padding, but a right-aligned one still lines up on the right.
    let fit = |i: usize, plain: &str, colored: String| -> String {
      let pad = " ".repeat(widths[i] - plain.width());
      match (self.columns[i].align, i == last) {
        (Align::Right, _) => format!("{pad}{colored}"),
        (_, true) => colored,
        (Align::Left, false) => format!("{colored}{pad}"),
      }
    };
    let mut out = String::new();
    let header: Vec<_> = self
      .columns
      .iter()
      .enumerate()
      .map(|(i, c)| {
        let header = clip(i, c.header);
        fit(i, &header, style.bold(&c.tone.paint(style, &header)))
      })
      .collect();
    writeln!(out, "{}", header.join("  ")).ok();
    let rule = "-".repeat(widths.iter().sum::<usize>() + 2 * last);
    writeln!(out, "{}", style.dim(&rule)).ok();
    for row in &self.rows {
      let cells: Vec<_> = row
        .iter()
        .take(self.columns.len())
        .enumerate()
        .map(|(i, c)| {
          let text = clip(i, &c.text);
          let colored = match c.emphasis {
            Emphasis::Plain => self.columns[i].tone.paint(style, &text),
            highlight => highlight.paint(style, &text),
          };
          fit(i, &text, colored)
        })
        .collect();
      writeln!(out, "{}", cells.join("  ")).ok();
    }
    out
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn table() -> Table {
    let mut table = Table::new(&[
      Column::left("课程 ID"),
      Column::left("课程名称"),
      Column::right("字节数"),
    ]);
    table.push(vec![
      Cell::new("1"),
      Cell::emphasized("计算机网络", Emphasis::Red),
      Cell::new("12"),
    ]);
    table.push(vec![Cell::new("22"), Cell::new("OS"), Cell::new("345")]);
    table
  }

  /// Drop ANSI SGR sequences, keeping the text.
  fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
      if c == '\x1b' {
        for c in chars.by_ref() {
          if c == 'm' {
            break;
          }
        }
      } else {
        out.push(c);
      }
    }
    out
  }

  #[test]
  fn columns_line_up_and_cjk_counts_as_two() {
    // Header widths are 7, 8 and 6; the first data row is the widest in each column.
    let lines: Vec<_> = table()
      .render(Style::PLAIN, None)
      .lines()
      .map(str::to_owned)
      .collect();
    assert_eq!(lines.len(), 4);
    let sp = |n: usize| " ".repeat(n);
    assert_eq!(lines[0], format!("课程 ID{}课程名称{}字节数", sp(2), sp(4)));
    assert_eq!(lines[1], "-".repeat(27));
    assert_eq!(lines[2], format!("1{}计算机网络{}12", sp(8), sp(6)));
    assert_eq!(lines[3], format!("22{}OS{}345", sp(7), sp(13)));
  }

  #[test]
  fn color_does_not_change_the_layout() {
    let table = table();
    let colored = table.render(Style::COLOR, None);
    assert!(colored.contains("\x1b[1;31m计算机网络\x1b[0m"));
    assert!(colored.contains("\x1b[1m字节数\x1b[0m"));
    assert_eq!(plain(&colored), table.render(Style::PLAIN, None));
    assert_eq!(
      plain(&table.render(Style::PLAIN, None)),
      table.render(Style::PLAIN, None)
    );
  }

  fn wide_table() -> Table {
    let mut table = Table::new(&[
      Column::left("作业 ID"),
      Column::flex("课程名称"),
      Column::flex("标题"),
      Column::left("截止"),
    ]);
    table.push(vec![
      Cell::new("1789493"),
      Cell::new("计算机组成与结构专题实验"),
      Cell::emphasized("ch11-File-System-Implementation 第六章作业", Emphasis::Red),
      Cell::new("11-26 23:59"),
    ]);
    table.push(vec![
      Cell::new("7"),
      Cell::new("OS"),
      Cell::new("第二次作业"),
      Cell::new("12-13 23:59"),
    ]);
    table
  }

  #[test]
  fn truncate_marks_the_cut_and_never_splits_a_wide_character() {
    assert_eq!(truncate("计算机网络原理", 7), "计算机…");
    assert_eq!(truncate("计算机网络原理", 8), "计算机…");
    assert_eq!(truncate("计算机网络原理", 12), "计算机网络…");
    assert_eq!(truncate("计算机网络原理", 14), "计算机网络原理");
    assert_eq!(truncate("abcdef", 4), "abc…");
    assert_eq!(truncate("abcdef", 1), "…");
    assert_eq!(truncate("abcdef", 0), "");
    assert_eq!(truncate("", 3), "");
  }

  #[test]
  fn a_wide_table_is_cut_to_the_terminal_width() {
    let table = wide_table();
    let natural = table.render(Style::PLAIN, None);
    assert!(natural.lines().all(|l| l.width() > 60));
    assert_eq!(natural, table.render(Style::PLAIN, Some(400)));
    // 60 columns leave 34 for the two text columns: 12 for the course, 21 for the title.
    let narrow = table.render(Style::PLAIN, Some(60));
    for line in narrow.lines() {
      assert!(line.width() <= 60, "{line} is {} columns", line.width());
    }
    let lines: Vec<&str> = narrow.lines().collect();
    // Short fixed columns keep their content; the long ones are cut and marked.
    assert!(lines[2].contains("1789493"));
    assert!(lines[2].contains("11-26 23:59"));
    assert!(lines[2].contains('…'));
    assert!(lines[3].contains("OS") && lines[3].contains("第二次作业"));
    assert_eq!(
      narrow.matches('…').count(),
      2,
      "both long cells of the first row"
    );
    // Color is added after the cut, so it never changes the layout.
    let colored = table.render(Style::COLOR, Some(60));
    assert_eq!(plain(&colored), narrow);
    assert!(colored.lines().all(|l| plain(l).width() <= 60));
    assert!(colored.contains("\x1b[1;31m") && colored.contains("…\x1b[0m"));
  }

  #[test]
  fn a_column_colors_the_cells_that_have_no_highlight_of_their_own() {
    let mut table = Table::new(&[
      Column::left("课程 ID").tone(Tone::Cyan),
      Column::flex("课程名称").tone(Tone::Blue),
      Column::left("截止时间").tone(Tone::Magenta),
    ]);
    table.push(vec![
      Cell::new("7"),
      Cell::new("操作系统"),
      Cell::emphasized("11-26 23:59", Emphasis::Bold),
    ]);
    table.push(vec![Cell::new(""), Cell::new(""), Cell::new("12-13 23:59")]);
    let colored = table.render(Style::COLOR, None);
    // Header and plain cells take the color of their column; a highlighted cell keeps it.
    assert!(colored.contains("\x1b[1m\x1b[1;36m课程 ID\x1b[0m\x1b[0m"));
    assert!(colored.contains("\x1b[1;36m7\x1b[0m"));
    assert!(colored.contains("\x1b[1m\x1b[1;34m课程名称\x1b[0m\x1b[0m"));
    assert!(colored.contains("\x1b[1;34m操作系统\x1b[0m"));
    assert!(colored.contains("\x1b[1m11-26 23:59\x1b[0m"));
    assert!(colored.contains("\x1b[1;35m12-13 23:59\x1b[0m"));
    // An empty cell stays empty (no escape sequences) and the layout does not change.
    assert_eq!(plain(&colored), table.render(Style::PLAIN, None));
    assert!(!table.render(Style::PLAIN, None).contains('\x1b'));
  }

  #[test]
  fn wrap_breaks_chinese_anywhere_and_latin_at_spaces() {
    assert_eq!(wrap("aa bb cc", 5), ["aa bb", "cc"]);
    assert_eq!(wrap("操作系统原理", 6), ["操作系", "统原理"]);
    // A word longer than the line is split; an empty text is one empty line.
    assert_eq!(wrap("abcdefgh", 3), ["abc", "def", "gh"]);
    assert_eq!(wrap("", 10), [""]);
    assert_eq!(wrap("a\n\nb", 10), ["a", "", "b"]);
    // The separator is kept when the next word fits on the line, dropped at a break.
    assert_eq!(wrap("操作系统 ch11 作业", 13), ["操作系统 ch11", "作业"]);
    assert_eq!(wrap("操作系统 ch11 作业", 12), ["操作系统", "ch11 作业"]);
    assert_eq!(wrap("a  b", 10), ["a b"]);
    assert_eq!(wrap("abc", 0), ["a", "b", "c"]);
  }

  #[test]
  fn fits_reports_whether_anything_would_be_cut() {
    let wide = wide_table();
    // The rule under the header is exactly as wide as the uncut table.
    let natural = wide
      .render(Style::PLAIN, None)
      .lines()
      .nth(1)
      .unwrap()
      .width();
    assert!(!wide.fits(natural) && wide.fits(natural + 1));
    assert!(wide.fits(200));
    assert!(!wide.fits(60));
    assert!(table().fits(28) && !table().fits(27));
  }

  #[test]
  fn narrow_records_keep_ids_and_titles_readable() {
    let table = wide_table();
    let colored = table.render_records(Style::COLOR, 30);
    let text = plain(&colored);
    assert_eq!(text, table.render_records(Style::PLAIN, 30));
    assert!(text.lines().all(|line| line.width() < 30));
    assert!(text.contains("作业 ID  1789493") && text.contains("第二次作业"));
    assert!(!text.contains('…'));
  }

  #[test]
  fn a_very_narrow_terminal_shaves_every_column() {
    let plain = wide_table().render(Style::PLAIN, Some(12));
    for line in plain.lines() {
      assert!(line.width() <= 12, "{line} is {} columns", line.width());
    }
    assert_eq!(plain.lines().count(), 4);
  }
}
