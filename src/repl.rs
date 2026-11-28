//! Small interactive frontend: aliases become ordinary CLI commands.
//! No shell execution, no implicit submission, no on-disk command history.
use crate::{
  AssignmentCommand, Cli, Command, MaterialCommand, RecordingCommand, View, run_with_cancel,
  shortcuts,
};
use anyhow::{Context, Result, bail, ensure};
use rustyline::{
  Editor,
  completion::Completer,
  error::ReadlineError,
  highlight::{CmdKind, Highlighter},
  hint::Hinter,
  history::DefaultHistory,
  validate::Validator,
};
use std::{
  borrow::Cow,
  io::{self, IsTerminal},
};
use unicode_width::UnicodeWidthStr;
use xjtulms::{codes, style::Style};

/// Replaces the operation codes of a command by the IDs of the lists the last queries showed.
/// Returns (kind, code, ID) for every number that stood for something else.
fn resolve_codes(cli: &mut Cli, codes: &codes::Shared) -> Result<Vec<(codes::Kind, u64, u64)>> {
  let locked = codes::lock(codes);
  let lists = &*locked;
  let mut used = Vec::new();
  let mut swap = |kind, argument: &mut u64| -> Result<()> {
    let id = lists.resolve(kind, *argument).map_err(anyhow::Error::msg)?;
    if id != *argument {
      used.push((kind, *argument, id));
      *argument = id;
    }
    Ok(())
  };
  match &mut cli.command {
    Command::Assignments { command } => match command {
      AssignmentCommand::List {
        course_id: Some(course_id),
        ..
      } => swap(codes::Kind::Course, course_id)?,
      AssignmentCommand::Show { activity_id }
      | AssignmentCommand::History { activity_id }
      | AssignmentCommand::Submit { activity_id, .. } => swap(codes::Kind::Homework, activity_id)?,
      _ => {}
    },
    Command::Materials { command } => match command {
      MaterialCommand::List { course_id } => swap(codes::Kind::Course, course_id)?,
      // `--all` downloads every file, so there is no file code to replace.
      MaterialCommand::Download { course_id, id, .. } => {
        swap(codes::Kind::Course, course_id)?;
        if let Some(id) = id {
          swap(codes::Kind::Material, id)?;
        }
      }
    },
    Command::Recordings { command } => match command {
      RecordingCommand::List { course_id } => swap(codes::Kind::Course, course_id)?,
      RecordingCommand::Sources { lesson_id } | RecordingCommand::Download { lesson_id, .. } => {
        swap(codes::Kind::Recording, lesson_id)?
      }
    },
    _ => {}
  }
  Ok(used)
}

enum Input {
  Empty,
  Help,
  Exit,
  Message(String),
  Command(Box<Cli>),
}

fn parse_line(line: &str, parent: &Cli) -> Result<Input> {
  let mut words =
    shell_words::split(line).context("引号未闭合，请把带空格的路径/说明放在成对引号中")?;
  if words.first().is_some_and(|s| s == "xjtulms") {
    words.remove(0);
  }
  let Some(first) = words.first() else {
    return Ok(Input::Empty);
  };
  if matches!(first.as_str(), "q" | "quit" | "exit" | ":q") {
    ensure!(words.len() == 1, "退出命令不接受参数");
    return Ok(Input::Exit);
  }
  if matches!(first.as_str(), "h" | "help" | "?") {
    if words.len() == 1 {
      return Ok(Input::Help);
    }
    words.remove(0);
    words.push("--help".into());
  }
  let explicit_session = words
    .iter()
    .any(|s| s == "--session-file" || s.starts_with("--session-file="));
  let width = columns(console::Term::stderr());
  let mut cli = match shortcuts::parse(words.into_iter().map(Into::into).collect(), width) {
    Ok(cli) => cli,
    Err(error) if !error.use_stderr() => {
      return Ok(Input::Message(shortcuts::help_text(
        &error,
        Style::stderr(),
        width,
      )));
    }
    Err(error) => return Err(error.into()),
  };
  ensure!(
    !matches!(cli.command, Command::Repl),
    "已经在 REPL 中；输入 h 查看帮助，q 退出"
  );
  ensure!(
    !matches!(
      cli.command,
      Command::Login {
        password_stdin: true,
        ..
      }
    ),
    "REPL 中请用 login 隐藏输入密码，或导入 Cookie；--password-stdin 会吞掉后续命令，已拒绝"
  );
  if !explicit_session {
    cli.session_file = parent.session_file.clone();
  }
  cli.json |= parent.json;
  cli.view = parent.view;
  cli.codes = parent.codes.clone();
  Ok(Input::Command(Box::new(cli)))
}

/// Terminal columns for the tables: the live terminal size, else a usable `COLUMNS` value
/// (piped output with forced alignment, or a test), else unlimited.
fn columns_from(value: Option<&std::ffi::OsStr>, terminal: Option<usize>) -> Option<usize> {
  terminal.or_else(|| {
    value
      .and_then(|v| v.to_str())
      .and_then(|s| s.parse::<usize>().ok())
      .filter(|columns| *columns >= 10)
  })
}

fn columns(term: console::Term) -> Option<usize> {
  let live = term
    .size_checked()
    .map(|(_, cols)| usize::from(cols))
    .filter(|n| *n > 0);
  columns_from(std::env::var_os("COLUMNS").as_deref(), live)
}

pub fn output_columns() -> Option<usize> {
  columns(console::Term::stdout())
}

struct PromptStyle(Style);

impl Highlighter for PromptStyle {
  fn highlight<'l>(&self, line: &'l str, _pos: usize) -> Cow<'l, str> {
    if !self.0.enabled() {
      return Cow::Borrowed(line);
    }
    let mut out = String::with_capacity(line.len());
    let mut chars = line.char_indices().peekable();
    let mut command_position = true;
    let mut session_value = false;
    let mut options = true;
    while let Some((start, ch)) = chars.next() {
      if ch.is_whitespace() {
        out.push(ch);
        continue;
      }
      // Keep quotes, escapes and unfinished input intact while the user is editing.
      let mut quote = None;
      let mut current = ch;
      loop {
        match current {
          '\\' if quote != Some('\'') => {
            chars.next();
          }
          '"' | '\'' if quote == Some(current) => quote = None,
          '"' | '\'' if quote.is_none() => quote = Some(current),
          _ => {}
        }
        if chars
          .peek()
          .is_none_or(|(_, next)| next.is_whitespace() && quote.is_none())
        {
          break;
        }
        current = chars.next().unwrap().1;
      }
      let end = chars.peek().map_or(line.len(), |(index, _)| *index);
      let token = &line[start..end];
      if session_value {
        out.push_str(token);
        session_value = false;
      } else if options && token.starts_with('-') {
        session_value = token == "--session-file";
        options = token != "--";
        out.push_str(&self.0.bold_blue(token));
      } else if command_position {
        out.push_str(&self.0.bold_cyan(token));
        command_position = matches!(
          token,
          "xjtulms" | "h" | "?" | "help" | "assignments" | "homework" | "materials" | "recordings"
        );
      } else {
        out.push_str(token);
      }
    }
    Cow::Owned(out)
  }

  fn highlight_char(&self, _: &str, _: usize, _: CmdKind) -> bool {
    self.0.enabled()
  }

  fn highlight_prompt<'b, 's: 'b, 'p: 'b>(
    &'s self,
    prompt: &'p str,
    _default: bool,
  ) -> Cow<'b, str> {
    let (name, rest) = prompt.split_once('>').unwrap_or((prompt, ""));
    Cow::Owned(format!(
      "{}{}",
      self.0.bold_cyan(name),
      self.0.dim(&format!(">{rest}"))
    ))
  }
}

impl rustyline::Helper for PromptStyle {}
impl Completer for PromptStyle {
  type Candidate = String;
}
impl Hinter for PromptStyle {
  type Hint = String;
}
impl Validator for PromptStyle {}

/// The start-up banner: the title and the key list share a line when the terminal is wide
/// enough, otherwise the keys are packed onto as few lines as fit (never wrapped by the terminal).
fn banner(style: Style, width: Option<usize>) -> String {
  const KEYS: [(&str, &str, &str); 4] = [
    ("c", " 查课程", "c 查课程"),
    ("hw", " 查未完成作业", "hw 查未完成作业"),
    ("h", " 帮助", "h 帮助"),
    ("q", " 退出", "q 退出"),
  ];
  let title = "xjtulms REPL";
  let colored = |key: &str, rest: &str| format!("{}{}", style.bold(key), rest);
  let room = width.map_or(usize::MAX, |columns| columns.saturating_sub(1).max(1));
  let all = KEYS
    .iter()
    .map(|(_, _, plain)| *plain)
    .collect::<Vec<_>>()
    .join(" · ");
  if title.width() + 3 + all.width() <= room {
    let keys = KEYS
      .iter()
      .map(|(key, rest, _)| colored(key, rest))
      .collect::<Vec<_>>()
      .join(" · ");
    return format!("{} · {keys}", style.bold(title));
  }
  let mut lines: Vec<String> = Vec::new();
  let mut used = 0;
  for &(key, rest, plain) in &KEYS {
    let wide = plain.width();
    match lines.last_mut() {
      Some(line) if used + 3 + wide <= room => {
        line.push_str(" · ");
        line.push_str(&colored(key, rest));
        used += 3 + wide;
      }
      _ => {
        lines.push(colored(key, rest));
        used = wide;
      }
    }
  }
  std::iter::once(style.bold(title))
    .chain(lines)
    .collect::<Vec<_>>()
    .join("\n")
}

/// Measure the plain text first so CJK glyphs and ANSI styling share the same layout.
fn help(style: Style, width: Option<usize>) -> String {
  use xjtulms::table::wrap;

  let room = width.unwrap_or(100).saturating_sub(1).max(8);
  let name_width = shortcuts::entries()
    .map(|e| e.name.width())
    .max()
    .unwrap_or(0);
  let args_width = shortcuts::entries()
    .map(|e| e.args.width())
    .max()
    .unwrap_or(0);
  let arg_col = 2 + name_width + 2;
  let desc_col = arg_col + args_width + 2;
  let wide = room >= desc_col + 20;
  let mut lines = vec![style.bold("短命令")];
  for (group, entries) in shortcuts::GROUPS {
    lines.push(String::new());
    lines.push(style.bold_blue(group));
    for entry in *entries {
      let name = style.bold_cyan(entry.name);
      let pad = " ".repeat(name_width - entry.name.width() + 2);
      if wide {
        let mut desc = wrap(entry.description, room - desc_col).into_iter();
        lines.push(format!(
          "  {name}{pad}{}{}{}",
          style.dim(entry.args),
          " ".repeat(args_width - entry.args.width() + 2),
          desc.next().unwrap_or_default(),
        ));
        lines.extend(desc.map(|line| format!("{}{line}", " ".repeat(desc_col))));
      } else {
        let mut args = wrap(entry.args, room.saturating_sub(arg_col).max(2)).into_iter();
        let first = args.next().unwrap_or_default();
        if first.is_empty() {
          lines.push(format!("  {name}"));
        } else {
          lines.push(format!("  {name}{pad}{}", style.dim(&first)));
          lines.extend(args.map(|s| format!("{}{}", " ".repeat(arg_col), style.dim(&s))));
        }
        lines.extend(
          wrap(entry.description, room - 4)
            .iter()
            .map(|s| format!("    {s}")),
        );
      }
    }
  }
  lines.push(String::new());
  lines.push(style.bold_blue("会话操作"));
  for (keys, action) in [
    ("h / help / ?", "查看帮助，h send 查看提交参数"),
    ("q / quit / exit", "退出，也可按 Ctrl-D"),
  ] {
    if room >= 42 {
      let mut description = wrap(action, room - 20).into_iter();
      lines.push(format!(
        "  {}{}{}",
        style.bold_cyan(keys),
        " ".repeat(18 - keys.width()),
        description.next().unwrap_or_default()
      ));
      lines.extend(description.map(|line| format!("{}{line}", " ".repeat(20))));
    } else {
      lines.extend(
        wrap(keys, room - 2)
          .iter()
          .map(|line| format!("  {}", style.bold_cyan(line))),
      );
      lines.extend(
        wrap(action, room - 4)
          .iter()
          .map(|line| format!("    {line}")),
      );
    }
  }
  lines.push(String::new());
  for hint in [
    "↑/↓ 翻阅历史。列表中的操作码可代替同类 ID，每次查询后重新编号。",
    "路径含空格时加引号。加 --json 查看完整数据。",
  ] {
    lines.extend(wrap(hint, room).iter().map(|line| style.dim(line)));
  }
  lines.join("\n")
}

pub async fn run(mut parent: Cli) -> Result<()> {
  let interactive = io::stdin().is_terminal();
  // Aligned and highlighted output is for a terminal (or CLICOLOR_FORCE); a pipe stays plain.
  let style = Style::stderr();
  // Without the file-history feature, rustyline uses only MemHistory.
  let mut editor = if interactive {
    let config = rustyline::Config::builder()
      .behavior(rustyline::Behavior::PreferTerm)
      .max_history_size(100)?
      .history_ignore_space(true)
      .build();
    let mut editor = Editor::<PromptStyle, DefaultHistory>::with_config(config)?;
    editor.set_helper(Some(PromptStyle(style)));
    Some(editor)
  } else {
    None
  };
  if interactive {
    eprintln!("{}", banner(style, columns(console::Term::stderr())));
  }
  // The operation codes of the lists this session has shown; each kind is explained once.
  let codes: codes::Shared = Default::default();
  parent.codes = codes.clone();
  let mut explained = std::collections::HashSet::new();
  let mut had_errors = false;
  let mut connection = None;
  loop {
    let line = if let Some(editor) = editor.as_mut() {
      match editor.readline("lms> ") {
        Ok(line) => line,
        Err(ReadlineError::Interrupted) => continue,
        Err(ReadlineError::Eof) => break,
        Err(error) => return Err(error.into()),
      }
    } else {
      let mut line = String::new();
      if io::stdin().read_line(&mut line)? == 0 {
        break;
      }
      line
    };
    // Ask for the size before every command, so resizing the terminal takes effect at once.
    parent.view = View::terminal(true);
    match parse_line(&line, &parent) {
      Ok(Input::Empty) => {}
      Ok(Input::Help) => eprintln!("{}", help(style, columns(console::Term::stderr()))),
      Ok(Input::Exit) => break,
      Ok(Input::Message(message)) => eprint!("{message}"),
      Ok(Input::Command(mut cli)) => {
        let substituted = match resolve_codes(&mut cli, &codes) {
          Ok(substituted) => substituted,
          Err(error) => {
            eprintln!("{}：{error:#}", style.bold_red("错误"));
            had_errors = true;
            continue;
          }
        };
        if !matches!(cli.command, Command::Login { .. }) {
          if let Some(editor) = editor.as_mut() {
            editor.add_history_entry(line.as_str())?;
          }
        }
        for (kind, code, id) in substituted {
          let note = format!("操作码 {code} → {} {id}", kind.label());
          eprintln!("{}", style.dim(&note));
        }
        if let Err(error) = run_with_cancel(*cli, &mut connection).await {
          eprintln!("{}：{error:#}", style.bold_red("错误"));
          had_errors = true;
        }
        for kind in codes::lock(&codes).take_fresh() {
          if explained.insert(kind) {
            // Three parts: one line when the terminal is wide enough, else one part per line.
            let hint = kind.hint();
            let parts: Vec<&str> = hint.split('；').collect();
            let lines = xjtulms::table::sentence(&parts, columns(console::Term::stderr()))
              .iter()
              .map(|line| style.dim(line))
              .collect::<Vec<_>>()
              .join("\n");
            eprintln!("{lines}");
          }
        }
      }
      Err(error) => {
        eprintln!("{}：{error:#}", style.bold_red("错误"));
        had_errors = true;
      }
    }
  }
  // Interactive errors do not kill the REPL. For a piped script, still report failure.
  if !interactive && had_errors {
    bail!("REPL 中有命令失败（已继续处理后续命令）");
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::path::PathBuf;

  fn parent() -> Cli {
    Cli {
      json: false,
      session_file: Some(PathBuf::from("parent-session.json")),
      view: View::PLAIN,
      codes: Default::default(),
      command: Command::Repl,
    }
  }
  fn command(line: &str) -> Cli {
    match parse_line(line, &parent()).unwrap() {
      Input::Command(cli) => *cli,
      _ => panic!("expected executable command"),
    }
  }

  #[test]
  fn short_commands_cover_every_operation() {
    assert!(matches!(command("c").command, Command::Courses { .. }));
    assert!(matches!(
      command("hw").command,
      Command::Assignments {
        command: AssignmentCommand::List {
          course_id: None,
          pending: false,
          all: false,
          include_submitted: false
        }
      }
    ));
    assert!(matches!(
      command("hw --include-submitted").command,
      Command::Assignments {
        command: AssignmentCommand::List {
          course_id: None,
          pending: false,
          all: false,
          include_submitted: true
        }
      }
    ));
    assert!(matches!(
      command("hw 123 --pending").command,
      Command::Assignments {
        command: AssignmentCommand::List {
          course_id: Some(123),
          pending: true,
          all: false,
          include_submitted: false
        }
      }
    ));
    assert!(matches!(
      command("show 45").command,
      Command::Assignments {
        command: AssignmentCommand::Show { activity_id: 45 }
      }
    ));
    assert!(matches!(
      command("his 45").command,
      Command::Assignments {
        command: AssignmentCommand::History { activity_id: 45 }
      }
    ));
    assert!(matches!(
      command("up answer.pdf").command,
      Command::Upload { .. }
    ));
    assert!(matches!(
      command("m 7").command,
      Command::Materials {
        command: MaterialCommand::List { course_id: 7 }
      }
    ));
    assert!(matches!(
      command("md 7 --all").command,
      Command::Materials {
        command: MaterialCommand::Download { all: true, .. }
      }
    ));
    assert!(matches!(
      command("v 7").command,
      Command::Recordings {
        command: RecordingCommand::List { course_id: 7 }
      }
    ));
    assert!(matches!(
      command("vs 8").command,
      Command::Recordings {
        command: RecordingCommand::Sources { lesson_id: 8 }
      }
    ));
    assert!(matches!(
      command("vd 8").command,
      Command::Recordings {
        command: RecordingCommand::Download { lesson_id: 8, .. }
      }
    ));
    assert!(matches!(command("me").command, Command::Status));
  }

  #[test]
  fn quoted_paths_and_comments_still_require_confirmation() {
    let cli = command(r#"send 123 -f "实验 报告.pdf" --comment '文字 说明' --dry-run"#);
    match cli.command {
      Command::Assignments {
        command:
          AssignmentCommand::Submit {
            activity_id,
            files,
            comment,
            dry_run,
            yes,
            ..
          },
      } => {
        assert_eq!(activity_id, 123);
        assert_eq!(files, vec![PathBuf::from("实验 报告.pdf")]);
        assert_eq!(comment.as_deref(), Some("文字 说明"));
        assert!(dry_run);
        assert!(!yes);
      }
      _ => panic!("wrong command"),
    }
    assert!(matches!(
      command("send 123 --comment answer").command,
      Command::Assignments {
        command: AssignmentCommand::Submit { yes: false, .. }
      }
    ));
    assert!(matches!(
      command("send 123 --comment answer --yes").command,
      Command::Assignments {
        command: AssignmentCommand::Submit { yes: true, .. }
      }
    ));
  }

  #[test]
  fn full_commands_and_global_options_remain_available() {
    assert!(command("--json hw").json);
    assert!(command("hw --json").json);
    assert!(matches!(
      command("xjtulms assignments list").command,
      Command::Assignments { .. }
    ));
    assert_eq!(command("me").session_file, parent().session_file);
    assert_eq!(
      command("--session-file other.json me").session_file,
      Some(PathBuf::from("other.json"))
    );
    assert_eq!(
      command("me --session-file=other.json").session_file,
      Some(PathBuf::from("other.json"))
    );
    let mut p = parent();
    p.json = true;
    let Input::Command(cli) = parse_line("hw", &p).unwrap() else {
      panic!()
    };
    assert!(cli.json);
    p.view.aligned = true;
    p.view.width = Some(80);
    let Input::Command(cli) = parse_line("me", &p).unwrap() else {
      panic!()
    };
    assert!(cli.view.aligned);
    assert_eq!(cli.view.width, Some(80));
  }

  #[test]
  fn banner_fits_the_terminal_without_wrapping() {
    let wide = banner(Style::PLAIN, Some(200));
    assert_eq!(
      wide,
      "xjtulms REPL · c 查课程 · hw 查未完成作业 · h 帮助 · q 退出"
    );
    assert_eq!(wide, banner(Style::PLAIN, None));
    assert_eq!(wide, banner(Style::PLAIN, Some(60)));
    let narrow = banner(Style::PLAIN, Some(40));
    assert_eq!(
      narrow,
      "xjtulms REPL\nc 查课程 · hw 查未完成作业 · h 帮助\nq 退出"
    );
    // Each key stays whole: below about 16 columns a key is wider than the terminal.
    assert_eq!(banner(Style::PLAIN, Some(20)).lines().count(), 4);
    for width in [200, 60, 40, 20, 16] {
      assert!(
        banner(Style::PLAIN, Some(width))
          .lines()
          .all(|line| line.width() < width),
        "{width} columns"
      );
    }
    assert_eq!(banner(Style::PLAIN, Some(14)).lines().count(), 5);
    let colored = banner(Style::COLOR, Some(40));
    assert!(colored.contains("\x1b[1mxjtulms REPL\x1b[0m\n\x1b[1mc\x1b[0m 查课程"));
  }

  #[test]
  fn table_width_comes_from_the_terminal_and_otherwise_from_columns() {
    let columns: Option<&std::ffi::OsStr> = Some(std::ffi::OsStr::new("120"));
    assert_eq!(columns_from(None, Some(100)), Some(100));
    assert_eq!(columns_from(columns, None), Some(120));
    assert_eq!(columns_from(Some(std::ffi::OsStr::new("9")), None), None);
    assert_eq!(columns_from(Some(std::ffi::OsStr::new("wide")), None), None);
    assert_eq!(columns_from(None, None), None);
  }

  #[test]
  fn help_exit_empty_and_errors_do_not_execute_commands() {
    for line in ["", "  ", "# comment"] {
      assert!(matches!(parse_line(line, &parent()).unwrap(), Input::Empty));
    }
    for line in ["h", "help", "?"] {
      assert!(matches!(parse_line(line, &parent()).unwrap(), Input::Help));
    }
    for line in ["q", "quit", "exit", ":q"] {
      assert!(matches!(parse_line(line, &parent()).unwrap(), Input::Exit));
    }
    for line in ["h hw", "hw --help", "help send", "--version"] {
      assert!(matches!(
        parse_line(line, &parent()).unwrap(),
        Input::Message(_)
      ));
    }
    for line in [
      "repl",
      "login --password-stdin",
      "up 'bad quote",
      "bad-command",
      "q extra",
    ] {
      assert!(parse_line(line, &parent()).is_err());
    }
  }

  #[test]
  fn highlighting_only_adds_escapes_and_keeps_the_text() {
    for width in [20, 40, 80, 110] {
      let plain = help(Style::PLAIN, Some(width));
      assert!(plain.lines().all(|line| line.width() < width));
      assert!(plain.contains("课程与作业") && plain.contains("课件与录像"));
    }
    assert!(help(Style::COLOR, Some(80)).contains("\x1b[1;36mshow\x1b[0m"));
    let prompt = PromptStyle(Style::COLOR).highlight_prompt("lms> ", true);
    assert_eq!(prompt, "\x1b[1;36mlms\x1b[0m\x1b[2m> \x1b[0m");
    assert_eq!(
      PromptStyle(Style::PLAIN).highlight_prompt("lms> ", true),
      "lms> "
    );
  }

  #[test]
  fn editing_keeps_quoted_flags_and_utf8_arguments_intact() {
    let input = r#"--json send 42 --comment "保留 --yes" -f 实验报告.pdf"#;
    let helper = PromptStyle(Style::COLOR);
    let rendered = helper.highlight(input, input.len());
    assert_eq!(console::strip_ansi_codes(&rendered), input);
    assert!(rendered.contains("\x1b[1;36msend\x1b[0m"));
    assert!(rendered.contains("\x1b[1;34m--comment\x1b[0m"));
    assert!(rendered.contains(r#""保留 --yes""#));
  }

  #[test]
  fn operation_codes_stand_for_the_ids_of_the_last_lists() {
    let codes: codes::Shared = Default::default();
    {
      let mut lists = codes::lock(&codes);
      lists.set(codes::Kind::Course, vec![33608, 33599]);
      lists.set(codes::Kind::Homework, vec![1825034, 1748777]);
      lists.set(codes::Kind::Material, vec![8916062]);
      lists.set(codes::Kind::Recording, vec![1823735]);
    }
    let homework = codes::Kind::Homework;
    let course = codes::Kind::Course;
    let mut cli = command("show 1");
    assert_eq!(
      resolve_codes(&mut cli, &codes).unwrap(),
      vec![(homework, 1, 1748777)]
    );
    assert!(matches!(
      cli.command,
      Command::Assignments {
        command: AssignmentCommand::Show {
          activity_id: 1748777
        }
      }
    ));
    for line in ["his 0", "send 0 --dry-run --comment x"] {
      let mut cli = command(line);
      assert_eq!(resolve_codes(&mut cli, &codes).unwrap().len(), 1);
      assert!(matches!(
        cli.command,
        Command::Assignments {
          command: AssignmentCommand::Show {
            activity_id: 1825034
          } | AssignmentCommand::History {
            activity_id: 1825034
          } | AssignmentCommand::Submit {
            activity_id: 1825034,
            ..
          }
        }
      ));
    }
    // The same number is a course for `hw`, `m` and `v`.
    for line in ["hw 0", "m 0", "v 0"] {
      let mut cli = command(line);
      assert_eq!(
        resolve_codes(&mut cli, &codes).unwrap(),
        vec![(course, 0, 33608)]
      );
    }
    // `md` takes a course code and, after --id, a material code.
    let mut cli = command("md 1 --id 0");
    assert_eq!(
      resolve_codes(&mut cli, &codes).unwrap(),
      vec![(course, 1, 33599), (codes::Kind::Material, 0, 8916062)]
    );
    assert!(matches!(
      cli.command,
      Command::Materials {
        command: MaterialCommand::Download {
          course_id: 33599,
          id: Some(8916062),
          ..
        }
      }
    ));
    for line in ["vs 0", "vd 0"] {
      let mut cli = command(line);
      assert_eq!(
        resolve_codes(&mut cli, &codes).unwrap(),
        vec![(codes::Kind::Recording, 0, 1823735)]
      );
    }
    // A real ID is left alone, and so is a command without IDs.
    let mut cli = command("show 1789493");
    assert!(resolve_codes(&mut cli, &codes).unwrap().is_empty());
    let mut cli = command("hw --include-submitted");
    assert!(resolve_codes(&mut cli, &codes).unwrap().is_empty());
    let mut cli = command("md 0 --all");
    assert_eq!(
      resolve_codes(&mut cli, &codes).unwrap(),
      vec![(course, 0, 33608)]
    );
  }

  #[test]
  fn an_unknown_operation_code_is_an_error_before_any_request() {
    let codes: codes::Shared = Default::default();
    codes::lock(&codes).set(codes::Kind::Homework, vec![1825034]);
    let mut cli = command("show 1");
    assert_eq!(
      resolve_codes(&mut cli, &codes).unwrap_err().to_string(),
      "操作码 1 超出范围：最近一次 hw 共列出 1 项（0–0）"
    );
    let mut cli = command("v 0");
    assert_eq!(
      resolve_codes(&mut cli, &codes).unwrap_err().to_string(),
      "操作码 0 还没有对应的课程 ID：先运行 c"
    );
  }

  #[test]
  fn shell_expressions_are_literal_not_executed() {
    let cli = command("up '$(echo secret)'");
    let Command::Upload { file } = cli.command else {
      panic!()
    };
    assert_eq!(file, PathBuf::from("$(echo secret)"));
  }
}
