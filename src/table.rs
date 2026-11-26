//! Aligned tables for the interactive REPL. One-shot commands keep tab-separated lines.
use std::fmt::Write as _;
use unicode_width::UnicodeWidthStr;

use crate::style::Style;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
  Left,
  Right,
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
}

impl Column {
  pub const fn left(header: &'static str) -> Self {
    Self {
      header,
      align: Align::Left,
    }
  }

  pub const fn right(header: &'static str) -> Self {
    Self {
      header,
      align: Align::Right,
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

  pub fn is_empty(&self) -> bool {
    self.rows.is_empty()
  }

  /// Bold header, a rule, then rows whose cells are separated by two spaces. A CJK character
  /// counts as two columns, so Chinese and ASCII text line up in the terminal.
  pub fn render(&self, style: Style) -> String {
    let last = self.columns.len().saturating_sub(1);
    let mut widths: Vec<_> = self.columns.iter().map(|c| c.header.width()).collect();
    for row in &self.rows {
      for (i, cell) in row.iter().enumerate() {
        if let Some(width) = widths.get_mut(i) {
          *width = (*width).max(cell.text.width());
        }
      }
    }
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
      .map(|(i, c)| fit(i, c.header, style.bold(c.header)))
      .collect();
    writeln!(out, "{}", header.join("  ")).ok();
    let rule = "-".repeat(widths.iter().sum::<usize>() + 2 * last);
    writeln!(out, "{}", style.dim(&rule)).ok();
    for row in &self.rows {
      let cells: Vec<_> = row
        .iter()
        .take(self.columns.len())
        .enumerate()
        .map(|(i, c)| fit(i, &c.text, c.emphasis.paint(style, &c.text)))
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
      .render(Style::PLAIN)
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
    let colored = table.render(Style::COLOR);
    assert!(colored.contains("\x1b[1;31m计算机网络\x1b[0m"));
    assert!(colored.contains("\x1b[1m字节数\x1b[0m"));
    assert_eq!(plain(&colored), table.render(Style::PLAIN));
    assert_eq!(
      plain(&table.render(Style::PLAIN)),
      table.render(Style::PLAIN)
    );
  }
}
