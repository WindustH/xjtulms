//! Shared command vocabulary for the shell and the REPL.
use std::ffi::OsString;

use clap::{CommandFactory, FromArgMatches};
use unicode_width::UnicodeWidthStr;
use xjtulms::style::Style;

use crate::Cli;

pub struct Shortcut {
  pub name: &'static str,
  pub path: &'static [&'static str],
  pub args: &'static str,
  pub description: &'static str,
}

const fn entry(
  name: &'static str,
  path: &'static [&'static str],
  args: &'static str,
  description: &'static str,
) -> Shortcut {
  Shortcut {
    name,
    path,
    args,
    description,
  }
}

pub const GROUPS: &[(&str, &[Shortcut])] = &[
  (
    "课程与作业",
    &[
      entry(
        "c",
        &["courses"],
        "[--search 关键词] [--all]",
        "查询本学期进行中的课程",
      ),
      entry(
        "hw",
        &["assignments", "list"],
        "[课程ID | --all] [--include-submitted]",
        "默认列出未提交作业",
      ),
      entry(
        "show",
        &["assignments", "show"],
        "<作业ID>",
        "查看题目、附件与评分",
      ),
      entry(
        "his",
        &["assignments", "history"],
        "<作业ID>",
        "查看历次提交",
      ),
      entry(
        "send",
        &["assignments", "submit"],
        "<作业ID> -f <文件>",
        "提交作业，加 --dry-run 预览",
      ),
      entry("up", &["upload"], "<文件>", "上传到个人资源库"),
    ],
  ),
  (
    "课件与录像",
    &[
      entry("m", &["materials", "list"], "<课程ID>", "列出课件"),
      entry(
        "md",
        &["materials", "download"],
        "<课程ID> --id <文件ID>",
        "下载课件，--all 下载整门课",
      ),
      entry("v", &["recordings", "list"], "<课程ID>", "列出录像"),
      entry("vs", &["recordings", "sources"], "<录像ID>", "查看可用机位"),
      entry(
        "vd",
        &["recordings", "download"],
        "<录像ID> [--track all]",
        "下载录像，默认电脑/PPT 画面",
      ),
    ],
  ),
  (
    "账号",
    &[
      entry("login", &["login"], "[-u 学号]", "登录思源学堂"),
      entry("me", &["status"], "", "查看登录状态"),
      entry("logout", &["logout"], "", "删除本机会话"),
    ],
  ),
];

pub fn entries() -> impl Iterator<Item = &'static Shortcut> {
  GROUPS.iter().flat_map(|(_, entries)| entries.iter())
}

pub fn parse(mut args: Vec<OsString>, width: Option<usize>) -> Result<Cli, clap::Error> {
  // Only expand at the command position. Filenames, including non-UTF-8 ones, are opaque.
  let mut i = 0;
  while let Some(word) = args.get(i).and_then(|w| w.to_str()) {
    match word {
      "--json" => i += 1,
      "--session-file" => i += 2,
      s if s.starts_with("--session-file=") => i += 1,
      _ => break,
    }
  }
  if args.get(i).is_some_and(|w| w == "help") {
    i += 1;
  }
  if let Some(entry) = args.get(i).and_then(|w| entries().find(|e| w == e.name)) {
    args.splice(i..=i, entry.path.iter().map(OsString::from));
  }
  let mut cmd = Cli::command();
  if let Some(width) = width {
    cmd = cmd
      .term_width(width.saturating_sub(1).max(1))
      .next_line_help(width < 60);
  }
  let mut matches =
    cmd.try_get_matches_from(std::iter::once(OsString::from("xjtulms")).chain(args))?;
  Cli::from_arg_matches_mut(&mut matches)
}

/// Clap aligns columns but can leave unbroken Chinese descriptions wider than the terminal.
pub fn help_text(error: &clap::Error, style: Style, width: Option<usize>) -> String {
  let text = if style.enabled() {
    error.render().ansi().to_string()
  } else {
    error.to_string()
  };
  let Some(width) = width else {
    return text;
  };
  let room = width.saturating_sub(1).max(2);
  let mut out = String::new();
  for line in text.lines() {
    let plain = console::strip_ansi_codes(line);
    if plain.width() > room {
      let indent = (plain.len() - plain.trim_start_matches(' ').len()).min(room / 2);
      let pad = " ".repeat(indent);
      let options = textwrap::Options::new(room).subsequent_indent(&pad);
      out.push_str(&textwrap::fill(line, options));
    } else {
      out.push_str(line);
    }
    out.push('\n');
  }
  out
}

pub fn help_styles() -> clap::builder::Styles {
  use clap::builder::styling::{AnsiColor, Styles};
  Styles::styled()
    .header(AnsiColor::Blue.on_default().bold())
    .usage(AnsiColor::Blue.on_default().bold())
    .literal(AnsiColor::Cyan.on_default().bold())
    .placeholder(AnsiColor::Magenta.on_default())
}

pub fn cli_help() -> String {
  let mut lines = vec!["短命令".to_owned()];
  for (group, entries) in GROUPS {
    let names = entries.iter().map(|entry| entry.name).collect::<Vec<_>>();
    lines.push(format!(
      "  {group}{}{}",
      " ".repeat(12 - unicode_width::UnicodeWidthStr::width(*group)),
      names.join("  ")
    ));
  }
  lines.push("\n示例".into());
  lines.push("  xjtulms hw --include-submitted\n  xjtulms help send\n  xjtulms repl".into());
  lines.join("\n")
}
