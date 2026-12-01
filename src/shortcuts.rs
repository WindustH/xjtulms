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
        "[课程ID|c0]",
        "列课程，传课程查看未完成作业与课件",
      ),
      entry("hw", &["hw"], "[ID|c0|h0]", "列作业，传作业查看详情"),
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
      entry(
        "quiz",
        &["quizzes", "list"],
        "[课程ID|c0]",
        "列出课堂测验（只读）",
      ),
      entry("up", &["upload"], "<文件>", "上传到个人资源库"),
    ],
  ),
  (
    "课件与录像",
    &[
      entry("m", &["materials", "list"], "<课程ID|c0>", "列出课件"),
      entry(
        "v",
        &["v"],
        "<ID|c0|v0>",
        "列课程录像，传录像查看详情和机位",
      ),
      entry("d", &["d"], "<目标> [选项]", "下载课件或录像，h d 查看用法"),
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

// Bind row references only to LMS identifiers, leaving filenames, comments and upload IDs literal.
fn bind_ids(cmd: clap::Command, lists: Option<&xjtulms::codes::Shared>) -> clap::Command {
  use xjtulms::codes::{self, Kind};
  let cmd = cmd.mut_args(|arg| {
    let name = arg.get_id().as_str();
    let kind = match name {
      "course_id" => Kind::Course,
      "quiz_id" => Kind::Quiz,
      "activity_id" => Kind::Homework,
      "id" => Kind::Material,
      "lesson_id" => Kind::Recording,
      "target" => {
        let lists = lists.cloned();
        return arg.value_parser(move |s: &str| codes::parse(s, lists.as_ref()));
      }
      _ => return arg,
    };
    let lists = lists.cloned();
    arg.value_parser(move |s: &str| {
      let selection = codes::parse(s, lists.as_ref())?;
      if selection.kind.is_some_and(|k| k != kind) {
        return Err(format!(
          "此处需要{}，请使用 {} 开头的操作码",
          kind.label(),
          kind.prefix()
        ));
      }
      Ok(selection.id)
    })
  });
  cmd.mut_subcommands(|sub| bind_ids(sub, lists))
}

pub fn parse(
  mut args: Vec<OsString>,
  width: Option<usize>,
  lists: Option<&xjtulms::codes::Shared>,
) -> Result<Cli, clap::Error> {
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
  let mut cmd = bind_ids(Cli::command(), lists);
  if let Some(width) = width {
    cmd = cmd
      .term_width(width.saturating_sub(1).max(1))
      .next_line_help(width < 60);
  }
  let mut matches =
    cmd.try_get_matches_from(std::iter::once(OsString::from("xjtulms")).chain(args))?;
  let mut leaf = &matches;
  while let Some((_, sub)) = leaf.subcommand() {
    leaf = sub;
  }
  let mut resolved = Vec::new();
  for name in [
    "target",
    "course_id",
    "activity_id",
    "quiz_id",
    "lesson_id",
    "id",
  ] {
    if let Ok(Some(mut raw)) = leaf.try_get_raw(name) {
      if let Some(value) = raw
        .next()
        .and_then(|v| v.to_str())
        .filter(|s| s.starts_with(char::is_alphabetic))
      {
        if let Ok(selection) = xjtulms::codes::parse(value, lists) {
          resolved.push((value.to_owned(), selection.id));
        }
      }
    }
  }
  let mut cli = Cli::from_arg_matches_mut(&mut matches)?;
  cli.resolved_codes = resolved;
  Ok(cli)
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
