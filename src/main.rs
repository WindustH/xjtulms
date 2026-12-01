mod quizzes;
mod repl;
mod shortcuts;

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
  io::{self, IsTerminal, Read, Write},
  path::{Path, PathBuf},
};
use unicode_width::UnicodeWidthStr;
use xjtulms::{
  api::LmsClient,
  auth,
  codes::{self, Kind, Selection},
  download::{download, safe_filename},
  model::{self, terminal_text, text},
  session::{self, Session},
  style::Style,
  submission::{Submission, check_assignment},
  table::{Cell, Column, Emphasis, Table, Tone, sentence, truncate, wrap},
};
use zeroize::Zeroizing;

#[derive(Parser)]
#[command(
  version,
  after_help = shortcuts::cli_help(),
  styles = shortcuts::help_styles(),
  about = "西安交通大学思源学堂 LMS CLI",
  long_about = "交大 LMS CLI：课程、作业、上传、课件和 RMS 课程录像。\n账号密码不会写入配置；只保存 LMS 会话。正式提交作业需要确认。"
)]
struct Cli {
  /// 输出 JSON，适合 jq/脚本；进度与提示写到 stderr
  #[arg(long, help_heading = "全局选项", global = true)]
  json: bool,
  /// 会话文件路径（包含登录凭据，请妥善保护）
  #[arg(
    long,
    help_heading = "全局选项",
    global = true,
    env = "XJTULMS_SESSION_FILE"
  )]
  session_file: Option<PathBuf>,
  #[arg(skip)]
  view: View,
  /// 操作码（由 REPL 设置）：最近一次查询结果的行号，可代替对应的 ID
  #[arg(skip)]
  codes: codes::Shared,
  #[arg(skip)]
  resolved_codes: Vec<(String, u64)>,
  #[command(subcommand)]
  command: Command,
}

#[derive(Subcommand)]
enum Command {
  /// 交互式命令行：c 查课程，hw 查作业，h 帮助，q 退出
  Repl,
  /// 通过交大统一身份认证登录，或导入浏览器 Cookie
  Login {
    /// 学号或 NetID
    #[arg(short, long, env = "XJTULMS_USERNAME")]
    username: Option<String>,
    /// 从 stdin 读取密码；默认隐藏输入，也支持 XJTULMS_PASSWORD
    #[arg(long, conflicts_with = "cookie_file")]
    password_stdin: bool,
    /// 单行 Cookie 请求头或 Netscape cookies.txt；仅导入 LMS 的 Cookie
    #[arg(long, conflicts_with = "username")]
    cookie_file: Option<PathBuf>,
  },
  /// 检查登录状态（不输出 Cookie）
  Status,
  /// 删除本机保存的 LMS 会话，不注销浏览器/其他设备
  Logout,
  /// 列出课程；传课程 ID 可查看未完成作业和课件
  Courses {
    /// 课程 ID 或操作码 c0
    #[arg(conflicts_with_all = ["all", "search"])]
    course_id: Option<u64>,
    /// 显示所有已选课程，包括历史、未开始及已结束的课程
    #[arg(long)]
    all: bool,
    /// 按课程名称搜索
    #[arg(short, long)]
    search: Option<String>,
  },
  /// 列未完成作业；课程 ID 或 c0 查该课，作业 ID 或 h0 查题目和提交
  Hw {
    target: Option<Selection>,
    /// 包含历史课程
    #[arg(long, conflicts_with = "target")]
    all: bool,
    /// 同时列出已提交作业
    #[arg(long)]
    include_submitted: bool,
    /// 只列未提交作业（默认）
    #[arg(long, overrides_with = "include_submitted")]
    pending: bool,
  },
  /// 课程 ID 或 c0 列录像，录像活动 ID 或 v0 查看详情和机位
  V { target: Selection },
  /// 下载课件或录像
  #[command(after_help = "示例
  xjtulms d 33608 --id 8916062
  xjtulms d 33608 --all
  xjtulms d 1823735 --track instructor

REPL
  d m0
  d v0
  d c0 --all")]
  D {
    /// 文件 ID、录像 ID、m0 或 v0；下载指定课程的课件时传课程 ID 或 c0
    target: Selection,
    /// 指定该课程的文件 ID 或课件码
    #[arg(long, conflicts_with_all = ["all", "track"])]
    id: Option<u64>,
    /// 下载该课程的所有课件
    #[arg(long, conflicts_with = "track")]
    all: bool,
    /// 录像机位，默认电脑/PPT 画面
    #[arg(long, value_enum)]
    track: Option<Track>,
    /// 下载目录
    #[arg(short, long, default_value = "downloads")]
    output: PathBuf,
    /// 覆盖已存在的文件
    #[arg(long)]
    overwrite: bool,
  },
  /// 课堂测验列表和详情（只读，不开始答题）
  Quizzes {
    #[command(subcommand)]
    command: quizzes::QuizCommand,
  },
  /// 作业列表、详情、历史记录和正式提交
  #[command(alias = "homework")]
  Assignments {
    #[command(subcommand)]
    command: AssignmentCommand,
  },
  /// 上传文件到个人资源库（不会提交作业）
  Upload { file: PathBuf },
  /// 课件列表与下载
  Materials {
    #[command(subcommand)]
    command: MaterialCommand,
  },
  /// RMS 课程录像列表、机位与下载
  Recordings {
    #[command(subcommand)]
    command: RecordingCommand,
  },
}

#[derive(Subcommand)]
enum AssignmentCommand {
  /// 列出本学期进行中课程未完成（未提交）的作业；传课程 ID 时只查这一门（自动翻页）
  List {
    /// 不指定则查询本学期进行中的课程；显式 ID 不受学期限制
    course_id: Option<u64>,
    /// 汇总所有学期、所有课程的作业
    #[arg(long, conflicts_with = "course_id")]
    all: bool,
    /// 只显示未完成（未提交）的作业；已是默认，保留给旧脚本
    #[arg(long, overrides_with = "include_submitted")]
    pending: bool,
    /// 同时列出已提交的作业
    #[arg(long)]
    include_submitted: bool,
  },
  /// 查看题目、截止时间、附件及我的最新提交/评分
  Show {
    /// 作业列表中的作业 ID
    activity_id: u64,
  },
  /// 查看我在此作业中的历次提交
  History {
    /// 作业列表中的作业 ID
    activity_id: u64,
  },
  /// 上传附件并正式提交；--dry-run 不执行任何上传/提交
  Submit {
    /// 作业列表中的作业 ID
    activity_id: u64,
    /// 本地文件，可重复指定
    #[arg(short, long = "file")]
    files: Vec<PathBuf>,
    /// 已上传的文件 ID，可重复指定
    #[arg(long = "upload-id")]
    upload_ids: Vec<u64>,
    /// 提交说明（与网页一样支持 HTML）
    #[arg(long, conflicts_with = "comment_file")]
    comment: Option<String>,
    /// 从 UTF-8 文件读取提交说明
    #[arg(long)]
    comment_file: Option<PathBuf>,
    /// 预览本次提交的内容和附件
    #[arg(long)]
    dry_run: bool,
    /// 跳过确认，供明确要提交的脚本使用
    #[arg(short, long)]
    yes: bool,
  },
}

#[derive(Subcommand)]
enum MaterialCommand {
  /// 列出课程中的课件及文件 ID
  List { course_id: u64 },
  /// 下载指定课程的课件；必须指定 --id 或 --all
  Download {
    course_id: u64,
    /// 从课件列表中选择文件 ID
    #[arg(long, required_unless_present = "all", conflicts_with = "all")]
    id: Option<u64>,
    /// 下载该课程的全部课件
    #[arg(long)]
    all: bool,
    /// 下载目录
    #[arg(short, long, default_value = "downloads")]
    output: PathBuf,
    /// 覆盖已存在的文件
    #[arg(long)]
    overwrite: bool,
  },
}

#[derive(Clone, Copy, ValueEnum)]
enum Track {
  All,
  Instructor,
  Encoder,
}
impl Track {
  fn matches(self, video: &Value) -> bool {
    match self {
      Self::All => true,
      Self::Instructor => video["label"] == "INSTRUCTOR",
      Self::Encoder => video["label"] == "ENCODER",
    }
  }
}
#[derive(Subcommand)]
enum RecordingCommand {
  /// 列出课程已发布的录像活动（不是直播 ID）
  List { course_id: u64 },
  /// 查看某节录像可用的机位和大小，不显示临时令牌
  Sources { lesson_id: u64 },
  /// 下载某节录像；默认电脑/PPT 画面，--track all 下载所有机位
  Download {
    lesson_id: u64,
    #[arg(long, value_enum, default_value = "encoder")]
    track: Track,
    /// 下载目录
    #[arg(short, long, default_value = "downloads")]
    output: PathBuf,
    /// 覆盖已存在的文件
    #[arg(long)]
    overwrite: bool,
  },
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
  let width = repl::output_columns();
  let mut cli = shortcuts::parse(std::env::args_os().skip(1).collect(), width, None)
    .unwrap_or_else(|e| {
      if e.use_stderr() {
        e.exit();
      }
      print!("{}", shortcuts::help_text(&e, Style::interactive(), width));
      std::process::exit(e.exit_code());
    });
  cli.view = View::terminal(false);
  let result = if matches!(&cli.command, Command::Repl) {
    repl::run(cli).await
  } else {
    run_with_cancel(cli, &mut None).await
  };
  if let Err(err) = result {
    eprintln!("{}：{err:#}", Style::stderr().bold_red("错误"));
    std::process::exit(1);
  }
}

struct Connection {
  path: PathBuf,
  saved: Session,
  client: LmsClient,
}

async fn run_with_cancel(cli: Cli, connection: &mut Option<Connection>) -> Result<()> {
  tokio::select! {
    result=run(cli, connection)=>result,
    _=tokio::signal::ctrl_c()=>{
      *connection = None;
      anyhow::bail!("操作被取消；若正在提交作业，请先在网站核对状态，不要直接重试");
    },
  }
}

fn json_output(value: &impl Serialize) -> Result<()> {
  let stdout = io::stdout();
  let mut out = stdout.lock();
  serde_json::to_writer_pretty(&mut out, value)?;
  writeln!(out)?;
  Ok(())
}
fn line_prompt(message: &str) -> Result<String> {
  ensure!(io::stdin().is_terminal(), "非交互终端：请明确提供所需参数");
  let config = rustyline::Config::builder()
    .behavior(rustyline::Behavior::PreferTerm)
    .build();
  let mut editor = rustyline::DefaultEditor::with_config(config)?;
  let line = editor.readline(message).context("输入已取消")?;
  Ok(line.trim().to_owned())
}
fn show_profile(profile: &Value, as_json: bool, view: View) -> Result<()> {
  let safe = json!({"id":profile["id"],"name":profile["name"],"user_no":profile["user_no"]});
  if as_json {
    json_output(&safe)
  } else {
    println!(
      "{}：{}（{}），用户 ID {}",
      view.style.green("已登录"),
      terminal_text(&text(profile, "name")),
      text(profile, "user_no"),
      text(profile, "id")
    );
    Ok(())
  }
}

async fn run(cli: Cli, connection: &mut Option<Connection>) -> Result<()> {
  let session_path = cli
    .session_file
    .clone()
    .map(Ok)
    .unwrap_or_else(session::default_path)?;
  match &cli.command {
    Command::Login {
      username,
      password_stdin,
      cookie_file,
    } => {
      let mut client = if let Some(path) = cookie_file {
        let cookie = session::cookie_from_file(path)?;
        LmsClient::new(Some(&Session {
          version: 1,
          cookie,
          user_id: 0,
        }))?
      } else {
        LmsClient::new(None)?
      };
      if cookie_file.is_none() {
        let username = username
          .clone()
          .map(Ok)
          .unwrap_or_else(|| line_prompt("学号/NetID："))?;
        let password = if *password_stdin {
          let mut value = Zeroizing::new(String::new());
          io::stdin().take(64 * 1024).read_to_string(&mut value)?;
          Zeroizing::new(value.trim_end_matches(['\r', '\n']).to_owned())
        } else if let Ok(value) = std::env::var("XJTULMS_PASSWORD") {
          Zeroizing::new(value)
        } else {
          ensure!(
            io::stdin().is_terminal(),
            "非交互登录请使用 --password-stdin 或 XJTULMS_PASSWORD"
          );
          Zeroizing::new(rpassword::prompt_password("密码（不回显）：")?)
        };
        auth::login(&mut client, &username, &password).await?;
      }
      let profile = client.profile().await?;
      client.user_id = profile["id"].as_u64().context("用户 ID 缺失")?;
      client.snapshot()?.save(&session_path)?;
      *connection = None;
      *codes::lock(&cli.codes) = Default::default();
      show_profile(&profile, cli.json, cli.view)?;
      if !cli.json {
        eprintln!("会话已保存：{}（不保存密码）", session_path.display());
      }
      return Ok(());
    }
    Command::Logout => {
      *connection = None;
      *codes::lock(&cli.codes) = Default::default();
      match std::fs::remove_file(&session_path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
      }
      if cli.json {
        json_output(&json!({"logged_out_locally":true}))?;
      } else {
        println!("本机会话已删除。浏览器会话不受影响。");
      }
      return Ok(());
    }
    Command::Repl => anyhow::bail!("已处于 REPL 中，不能嵌套启动"),
    _ => {}
  }
  let saved = Session::load(&session_path)?;
  if codes::lock(&cli.codes).enter_session(&session_path, saved.user_id) {
    ensure!(
      cli.resolved_codes.is_empty(),
      "账号或会话文件已经变更，请重新列出资源后再用操作码"
    );
  }
  for (code, id) in &cli.resolved_codes {
    eprintln!("{}", cli.view.style.dim(&format!("操作码 {code} → {id}")));
  }
  // Reload the small session file to notice account changes made by another process.
  if connection
    .as_ref()
    .is_none_or(|c| c.path != session_path || c.saved != saved)
  {
    let client = LmsClient::new(Some(&saved))?;
    *connection = Some(Connection {
      path: session_path.clone(),
      saved,
      client,
    });
  }
  let active = connection.as_mut().expect("initialized connection");
  let result = execute(&active.client, &cli.command, cli.json, cli.view, &cli.codes).await;
  // Preserve rotated LMS cookies even after a read or a partially failed operation.
  if let Ok(current) = active.client.snapshot() {
    if current != active.saved {
      match current.save(&session_path) {
        Ok(()) => active.saved = current,
        Err(e) => eprintln!("警告：会话更新保存失败：{e}"),
      }
    }
  }
  result
}

/// How human-readable output is rendered.
#[derive(Clone, Copy)]
struct View {
  number_rows: bool,
  aligned: bool,
  style: Style,
  /// Terminal width in columns; an aligned table is cut to fit it instead of wrapping.
  width: Option<usize>,
}

impl Default for View {
  fn default() -> Self {
    Self::PLAIN
  }
}

impl View {
  /// Plain output: no alignment changes, no escape sequences.
  const PLAIN: Self = Self {
    number_rows: false,
    aligned: false,
    style: Style::PLAIN,
    width: None,
  };

  fn terminal(in_repl: bool) -> Self {
    if xjtulms::style::aligned() {
      Self {
        number_rows: in_repl,
        aligned: true,
        style: Style::interactive(),
        width: repl::output_columns(),
      }
    } else {
      Self::PLAIN
    }
  }
}

/// A dim note made of parts joined by `；`. When the terminal is too narrow for one line,
/// each part gets its own line (cut to the width), so the note itself never wraps.
fn note(parts: &[&str], style: Style, width: Option<usize>) -> String {
  let lines = sentence(parts, width);
  lines
    .iter()
    .map(|line| style.dim(line))
    .collect::<Vec<_>>()
    .join("\n")
}

/// Print a table, or a dim note when there is nothing to list.
fn print_list(mut table: Table, kind: Kind, view: View, empty: &str) {
  if view.number_rows {
    table.number_rows("操作码", kind.prefix());
  }
  print_table(&table, view, empty);
}

fn print_table(table: &Table, view: View, empty: &str) {
  if table.is_empty() {
    println!("{}", view.style.dim(empty));
  } else if let Some(width) = view.width.filter(|&w| w <= 52 && !table.fits(w)) {
    print!("{}", table.render_records(view.style, width));
  } else {
    print!("{}", table.render(view.style, view.width));
    if view.width.is_some_and(|width| !table.fits(width)) {
      println!(
        "{}",
        note(
          &[
            "… 表示因终端宽度被截断的内容",
            "加宽终端或用 --json 查看完整内容",
          ],
          view.style,
          view.width
        )
      );
    }
  }
}

/// Preserve table row positions when building operation codes.
fn ids_of(list: &[Value]) -> Result<Vec<u64>> {
  list
    .iter()
    .map(|v| v["id"].as_u64().context("列表条目缺少 ID，无法编号"))
    .collect()
}

fn remember(codes: &codes::Shared, kind: Kind, ids: Vec<u64>) {
  codes::lock(codes).set(kind, ids);
}

async fn execute(
  client: &LmsClient,
  command: &Command,
  as_json: bool,
  view: View,
  codes: &codes::Shared,
) -> Result<()> {
  match command {
    Command::Status => show_profile(&client.profile().await?, as_json, view)?,
    Command::Courses {
      course_id: Some(id),
      ..
    } => course_overview(client, *id, codes, as_json, view).await?,
    Command::Courses {
      course_id: None,
      search,
      all,
    } => {
      let mut courses = client.selected_courses(*all).await?;
      if let Some(query) = search {
        courses.retain(|c| {
          text(c, "name")
            .to_lowercase()
            .contains(&query.to_lowercase())
        });
      }
      remember(codes, Kind::Course, ids_of(&courses)?);
      if as_json {
        json_output(&courses)?;
      } else if view.aligned {
        print_list(
          course_table(&courses),
          Kind::Course,
          view,
          "没有符合条件的课程。",
        );
      } else {
        println!("课程 ID\t课程名称\t所属学期");
        for c in courses {
          println!(
            "{}\t{}\t{}",
            text(&c, "id"),
            terminal_text(&text(&c, "name")),
            terminal_text(&model::semester_label(&c))
          );
        }
      }
    }
    Command::Hw {
      target,
      all,
      include_submitted,
      pending,
    } => {
      let course_id = if let Some(target) = target {
        if target_kind(client, *target, Kind::Homework, codes).await? == Kind::Homework {
          ensure!(!include_submitted && !pending, "作业详情不接受列表筛选选项");
          return assignments(
            client,
            &AssignmentCommand::Show {
              activity_id: target.id,
            },
            codes,
            as_json,
            view,
          )
          .await;
        }
        Some(target.id)
      } else {
        None
      };
      assignments(
        client,
        &AssignmentCommand::List {
          course_id,
          all: *all,
          include_submitted: *include_submitted,
          pending: *pending,
        },
        codes,
        as_json,
        view,
      )
      .await?;
    }
    Command::V { target } => {
      if target_kind(client, *target, Kind::Recording, codes).await? == Kind::Course {
        recordings(
          client,
          &RecordingCommand::List {
            course_id: target.id,
          },
          codes,
          as_json,
          view,
        )
        .await?;
      } else {
        recording_detail(client, target.id, as_json, view).await?;
      }
    }
    Command::D {
      target,
      id,
      all,
      track,
      output,
      overwrite,
    } => {
      let known_course = codes::lock(codes).material_course(target.id);
      let course_files = if *all || id.is_some() {
        ensure!(
          target.kind.is_none_or(|k| k == Kind::Course),
          "--all 和 --id 需要课程 ID 或 c 操作码"
        );
        Some((target.id, *id))
      } else if target.kind == Some(Kind::Material)
        || (target.kind.is_none() && known_course.is_some() && track.is_none())
      {
        ensure!(track.is_none(), "--track 只适用于录像");
        ensure!(
          target.kind.is_some() || !codes::lock(codes).contains(Kind::Recording, target.id),
          "课件和录像列表中都有此 ID，请使用 m 或 v 操作码"
        );
        Some((
          known_course.context("请先列出课件，或使用 d 课程ID --id 文件ID")?,
          Some(target.id),
        ))
      } else {
        None
      };
      if let Some((course_id, id)) = course_files {
        download_course_materials(client, course_id, id, output, *overwrite, as_json, view).await?;
      } else if target.kind == Some(Kind::Recording) || track.is_some() {
        ensure!(
          target.kind.is_none_or(|k| k == Kind::Recording),
          "--track 需要录像 ID 或 v 操作码"
        );
        recordings(
          client,
          &RecordingCommand::Download {
            lesson_id: target.id,
            track: track.unwrap_or(Track::Encoder),
            output: output.clone(),
            overwrite: *overwrite,
          },
          codes,
          as_json,
          view,
        )
        .await?;
      } else {
        ensure!(target.kind.is_none(), "请使用 d m0、d v0 或 d c0 --all");
        let id = target.id;
        if let Some(activity) = client
          .optional_activity(id)
          .await?
          .filter(|a| a["type"] == "lesson")
        {
          download_recording(
            client,
            &activity,
            Track::Encoder,
            output,
            *overwrite,
            as_json,
            view,
          )
          .await?;
        } else {
          let file = client.get(&format!("/api/uploads/{id}")).await?;
          ensure!(file["id"].as_u64() == Some(id), "文件 ID 与目标不符");
          let name = file["name"].as_str().context("文件缺少名称")?;
          let directory = file["course_id"]
            .as_u64()
            .map_or_else(|| output.clone(), |course| output.join(course.to_string()));
          download_materials(
            client,
            [(id, name.to_owned())],
            &directory,
            *overwrite,
            as_json,
            view,
          )
          .await?;
        }
      }
    }
    Command::Quizzes { command } => quizzes::run(client, command, codes, as_json, view).await?,
    Command::Upload { file } => {
      let result = client.upload(file).await?;
      if as_json {
        json_output(&result)?;
      } else {
        println!(
          "{}：ID {}  {}（未提交作业）",
          view.style.green("上传成功"),
          text(&result, "id"),
          terminal_text(&text(&result, "name"))
        );
      }
    }
    Command::Assignments { command } => assignments(client, command, codes, as_json, view).await?,
    Command::Materials { command } => materials(client, command, codes, as_json, view).await?,
    Command::Recordings { command } => recordings(client, command, codes, as_json, view).await?,
    Command::Login { .. } | Command::Logout | Command::Repl => unreachable!(),
  }
  Ok(())
}

/// Course IDs and activity IDs belong to independent namespaces. Use observed rows,
/// then the user's full course list, including historical courses, for an untyped ID.
async fn target_kind(
  client: &LmsClient,
  target: Selection,
  activity: Kind,
  codes: &codes::Shared,
) -> Result<Kind> {
  if let Some(kind) = target.kind {
    ensure!(
      kind == Kind::Course || kind == activity,
      "需要课程 ID 或{}，可使用 c0 或 {}0",
      activity.label(),
      activity.prefix()
    );
    return Ok(kind);
  }
  {
    let known = codes::lock(codes);
    let course = known.contains(Kind::Course, target.id);
    let item = known.contains(activity, target.id);
    ensure!(
      !(course && item),
      "两类列表中都有 ID {}，请使用带前缀的操作码",
      target.id
    );
    if course {
      return Ok(Kind::Course);
    }
    if item {
      return Ok(activity);
    }
  }
  let courses = client.courses().await?;
  Ok(
    if courses.iter().any(|c| c["id"].as_u64() == Some(target.id)) {
      Kind::Course
    } else {
      activity
    },
  )
}

async fn course_overview(
  client: &LmsClient,
  id: u64,
  codes: &codes::Shared,
  as_json: bool,
  view: View,
) -> Result<()> {
  let (courses, (pending, _), activities) = tokio::try_join!(
    client.courses(),
    assignment_list(client, Some(id), true, false),
    client.activities(id)
  )?;
  let course = courses
    .iter()
    .find(|c| c["id"].as_u64() == Some(id))
    .context("已选课程中没有这个课程 ID")?;
  let files = model::materials(&activities);
  {
    let mut lists = codes::lock(codes);
    lists.set(Kind::Homework, ids_of(&pending)?);
    lists.set_materials(id, files.iter().map(|f| f.id).collect());
  }
  if as_json {
    return json_output(&json!({"course":course,"assignments":pending,"materials":files}));
  }
  println!(
    "{}  [{id}]  {}",
    view.style.bold_blue(&terminal_text(&text(course, "name"))),
    terminal_text(&model::semester_label(course))
  );
  println!("\n{}", view.style.bold("未完成作业"));
  print_list(
    assignment_table(&pending, false, chrono::Utc::now()),
    Kind::Homework,
    view,
    "没有未完成的作业。",
  );
  println!("\n{}", view.style.bold("课件"));
  print_list(material_table(&files), Kind::Material, view, "没有课件。");
  Ok(())
}

fn course_table(courses: &[Value]) -> Table {
  let mut table = Table::new(&[
    Column::left("课程 ID").tone(Tone::Cyan),
    Column::flex("课程名称").tone(Tone::Blue),
    Column::flex("所属学期").tone(Tone::Magenta),
  ]);
  for c in courses {
    table.push(vec![
      Cell::new(text(c, "id")),
      Cell::new(terminal_text(&text(c, "name"))),
      Cell::new(terminal_text(&model::semester_label(c))),
    ]);
  }
  table
}

/// Returns the kept assignments and how many submitted ones the default filter hid.
async fn assignment_list(
  client: &LmsClient,
  course_id: Option<u64>,
  pending_only: bool,
  all: bool,
) -> Result<(Vec<Value>, usize)> {
  let mut list = match course_id {
    Some(id) => client.assignments(id).await?,
    None => client.scoped_assignments(all).await?,
  };
  let total = list.len();
  if pending_only {
    list.retain(|a| a["submitted"] != true);
  }
  let hidden = total - list.len();
  Ok((list, hidden))
}

/// Unfinished homework is highlighted by urgency: overdue in red, due within three days
/// in yellow. Submitted homework is green; a pending homework with time left has no highlight,
/// so it shows the color of its column.
fn assignment_status(a: &Value, now: chrono::DateTime<chrono::Utc>) -> (&'static str, Emphasis) {
  if a["submitted"] == true {
    return ("已提交", Emphasis::Green);
  }
  let due = model::deadline(a)
    .as_str()
    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
    .map(|due| due.with_timezone(&chrono::Utc));
  let emphasis = match due {
    Some(due) if due < now => Emphasis::Red,
    Some(due) if due - now <= chrono::Duration::hours(72) => Emphasis::Yellow,
    _ => Emphasis::Plain,
  };
  ("未提交", emphasis)
}

/// The due date follows the status highlight, but a submitted homework's date has none
/// (it then takes the color of the column).
fn deadline_emphasis(emphasis: Emphasis) -> Emphasis {
  match emphasis {
    Emphasis::Green => Emphasis::Plain,
    other => other,
  }
}

/// Columns of one course's homework. Identifiers, dates and names carry the color of their
/// column; the status keeps the urgency highlight and the title stays uncolored.
fn assignment_columns() -> Vec<Column> {
  vec![
    Column::left("作业 ID").tone(Tone::Cyan),
    Column::left("提交状态"),
    Column::left("截止时间（北京时间）").tone(Tone::Magenta),
    Column::flex("标题"),
  ]
}

fn assignment_table(list: &[Value], by_course: bool, now: chrono::DateTime<chrono::Utc>) -> Table {
  let mut columns = Vec::new();
  if by_course {
    columns.extend([
      Column::left("课程 ID").tone(Tone::Cyan),
      Column::flex("课程名称").tone(Tone::Blue),
    ]);
  }
  columns.extend(assignment_columns());
  let mut table = Table::new(&columns);
  let mut course = None;
  for a in list {
    let mut row = Vec::new();
    if by_course {
      // The list is grouped by course: show the course only when it changes.
      let id = text(a, "course_id");
      if course.as_ref().is_none_or(|seen| *seen != id) {
        course = Some(id.clone());
        row.extend([
          Cell::new(id),
          Cell::new(terminal_text(&text(a, "course_name"))),
        ]);
      } else {
        row.extend([Cell::new(""), Cell::new("")]);
      }
    }
    let (status, emphasis) = assignment_status(a, now);
    row.extend([
      Cell::new(text(a, "id")),
      Cell::emphasized(status, emphasis),
      Cell::emphasized(
        model::beijing_time(model::deadline(a)),
        deadline_emphasis(emphasis),
      ),
      Cell::new(terminal_text(&text(a, "title"))),
    ]);
    table.push(row);
  }
  table
}

/// One submission as it is shown to people.
struct SubmissionFacts {
  time: String,
  version: &'static str,
  score: Option<String>,
  uploads: Vec<(String, String, u64)>,
  comment: String,
  instructor_comment: String,
}

/// The score once the teacher has given one: the server sends a number or a string.
fn score_text(v: &Value) -> Option<String> {
  match v {
    Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
    Value::Number(n) => Some(n.to_string()),
    _ => None,
  }
}

fn human_bytes(bytes: u64) -> String {
  const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
  let mut value = bytes as f64;
  let mut unit = 0;
  while value >= 1024.0 && unit + 1 < UNITS.len() {
    value /= 1024.0;
    unit += 1;
  }
  if unit == 0 {
    format!("{bytes} B")
  } else {
    format!("{value:.2} {}", UNITS[unit])
  }
}

/// (ID, name, size) of the files attached to a homework or to a submission.
fn uploads_of(v: &Value) -> Vec<(String, String, u64)> {
  v.as_array()
    .map(|list| {
      list
        .iter()
        .map(|u| {
          (
            text(u, "id"),
            terminal_text(&text(u, "name")),
            u["size"].as_u64().unwrap_or(0),
          )
        })
        .collect()
    })
    .unwrap_or_default()
}

fn submission_facts(s: &Value) -> SubmissionFacts {
  let version = if s["is_draft"] == true {
    "草稿"
  } else if s["is_redo"] == true {
    "退回重做"
  } else if s["is_in_review"] == true {
    "互评中"
  } else if s["is_latest_version"] == true {
    "最新版本"
  } else {
    "历史版本"
  };
  SubmissionFacts {
    time: model::beijing_time(&s["submitted_at"]),
    version,
    score: score_text(&s["score"]),
    uploads: uploads_of(&s["uploads"]),
    comment: terminal_text(&model::plain_html(s["comment"].as_str().unwrap_or(""))),
    instructor_comment: terminal_text(&model::plain_html(
      s["instructor_comment"].as_str().unwrap_or(""),
    )),
  }
}

/// An attachment as `ID  name (size)`: the size is dim and the line stays within `room`.
fn listed(id: &str, name: &str, size: Option<u64>, style: Style, room: usize) -> String {
  let plain = format!("{id}  {name}");
  let note = size.map_or_else(String::new, |size| format!("  ({})", human_bytes(size)));
  if plain.width() + note.width() <= room {
    format!("{plain}{}", style.dim(&note))
  } else {
    truncate(&format!("{plain}{note}"), room)
  }
}

/// Lines of a labelled block. The first one starts with the bold label (padded to `width`
/// columns), the others are indented under the value; no line is wider than `room`.
fn labelled(
  out: &mut Vec<String>,
  label: &str,
  width: usize,
  indent: usize,
  lines: &[(String, Emphasis)],
  room: usize,
  style: Style,
) {
  let budget = room.saturating_sub(indent + width + 2);
  for (i, (text, emphasis)) in lines.iter().enumerate() {
    let value = emphasis.paint(style, &truncate(text, budget));
    let lead = " ".repeat(indent + if i == 0 { 0 } else { width + 2 });
    if i == 0 {
      let pad = " ".repeat(width - label.width());
      out.push(format!("{lead}{}{pad}  {value}", style.bold(label)));
    } else {
      out.push(format!("{lead}{value}"));
    }
  }
}

/// `show` in the REPL: the homework and my submission as labelled text instead of raw JSON.
fn assignment_detail(a: &Value, submitted: &Value, activity_id: u64, view: View) -> String {
  let style = view.style;
  let room = view.width.map_or(usize::MAX, |w| w.saturating_sub(1));
  let mine = submission_facts(submitted);
  let is_submitted = !submitted["id"].is_null();
  let emphasis = if is_submitted {
    Emphasis::Green
  } else {
    assignment_status(a, chrono::Utc::now()).1
  };
  let mut status = String::from(if is_submitted {
    "已提交"
  } else {
    "未提交"
  });
  if is_submitted {
    if let Some(score) = &mine.score {
      status.push_str(&format!(" · 得分 {score}"));
    }
    if let Some(n) = a["user_submit_count"].as_u64() {
      status.push_str(&format!(" · 提交 {n} 次"));
    }
    if a["data"]["allow_retract"] == true {
      status.push_str(" · 可撤回");
    }
  } else {
    match emphasis {
      Emphasis::Red => status.push_str("（已过截止时间）"),
      Emphasis::Yellow => status.push_str("（三天内截止）"),
      _ => {}
    }
  }
  let title = terminal_text(&text(a, "title"));
  let id = format!("[{activity_id}]");
  let mut out = if title.width() + 2 + id.width() <= room {
    vec![format!("{}  {}", style.bold(&title), style.bold_cyan(&id))]
  } else {
    let mut lines = wrap(&title, room)
      .iter()
      .map(|s| style.bold(s))
      .collect::<Vec<_>>();
    lines.push(style.bold_cyan(&id));
    lines
  };
  let head = [
    ("状态", status, emphasis),
    (
      "开始",
      model::beijing_time(&a["start_time"]),
      Emphasis::Plain,
    ),
    (
      "截止",
      model::beijing_time(model::deadline(a)),
      deadline_emphasis(emphasis),
    ),
  ];
  for (label, value, color) in head {
    labelled(&mut out, label, 4, 0, &[(value, color)], room, style);
  }
  // The problem statement is prose: it wraps at the terminal width instead of being cut.
  let description: Vec<String> = model::plain_html(a["data"]["description"].as_str().unwrap_or(""))
    .lines()
    .flat_map(|line| wrap(&terminal_text(line), room.saturating_sub(2)))
    .collect();
  out.push(String::new());
  out.push(style.bold("题目"));
  if description.is_empty() {
    out.push(style.dim(&truncate("  （无文字说明，题目见附件）", room)));
  } else {
    out.extend(description.iter().map(|line| format!("  {line}")));
  }
  let attachments = uploads_of(&a["uploads"]);
  out.push(String::new());
  out.push(style.bold("题目附件"));
  if attachments.is_empty() {
    out.push(style.dim(&truncate("  无", room)));
  } else {
    out.extend(attachments.iter().map(|(id, name, size)| {
      format!(
        "  {}",
        listed(id, name, Some(*size), style, room.saturating_sub(2))
      )
    }));
  }
  out.push(String::new());
  out.push(style.bold("我的提交"));
  if !is_submitted {
    out.push(truncate("  尚未提交", room));
  } else {
    let header = format!(
      "#{}  {}  {}",
      text(submitted, "id"),
      mine.time,
      mine.version
    );
    out.push(format!("  {}", truncate(&header, room.saturating_sub(2))));
    let width = if mine.instructor_comment.is_empty() {
      4
    } else {
      8
    };
    let body = room.saturating_sub(width + 4);
    let comment: Vec<(String, Emphasis)> = if mine.comment.is_empty() {
      vec![("（无）".to_owned(), Emphasis::Dim)]
    } else {
      wrap(&mine.comment, body)
        .into_iter()
        .map(|line| (line, Emphasis::Plain))
        .collect()
    };
    labelled(&mut out, "说明", width, 2, &comment, room, style);
    if mine.uploads.is_empty() {
      labelled(
        &mut out,
        "附件",
        width,
        2,
        &[("无".to_owned(), Emphasis::Dim)],
        room,
        style,
      );
    } else {
      let pad = " ".repeat(width - 4);
      for (i, (id, name, size)) in mine.uploads.iter().enumerate() {
        let prefix = if i == 0 {
          format!("  {}{pad}  ", style.bold("附件"))
        } else {
          " ".repeat(width + 4)
        };
        let line = listed(id, name, Some(*size), style, room.saturating_sub(width + 4));
        out.push(format!("{prefix}{line}"));
      }
    }
    let grade = mine.score.clone().unwrap_or_else(|| "尚未评阅".to_owned());
    let color = if mine.score.is_some() {
      Emphasis::Green
    } else {
      Emphasis::Plain
    };
    labelled(&mut out, "评分", width, 2, &[(grade, color)], room, style);
    if !mine.instructor_comment.is_empty() {
      let lines: Vec<(String, Emphasis)> = wrap(&mine.instructor_comment, body)
        .into_iter()
        .map(|line| (line, Emphasis::Plain))
        .collect();
      labelled(&mut out, "教师评语", width, 2, &lines, room, style);
    }
  }
  let prefix = if view.number_rows { "" } else { "xjtulms " };
  let hint = format!("完整数据：{prefix}hw {activity_id} --json");
  out.extend(wrap(&hint, room).iter().map(|s| style.dim(s)));
  let mut text = out.join("\n");
  text.push('\n');
  text
}

/// `history` in the REPL: one row per submission, newest first.
fn submission_table(history: &Value) -> Table {
  let mut list: Vec<Value> = history["list"].as_array().cloned().unwrap_or_default();
  list.sort_by_key(|x| std::cmp::Reverse(text(x, "submitted_at")));
  let has_comment = list.iter().any(|s| {
    s["instructor_comment"]
      .as_str()
      .is_some_and(|c| !c.trim().is_empty())
  });
  let mut columns = vec![
    Column::left("提交 ID").tone(Tone::Cyan),
    Column::left("提交时间（北京时间）").tone(Tone::Magenta),
    Column::left("版本"),
    Column::right("得分"),
    Column::right("附件数"),
    Column::flex("说明"),
  ];
  if has_comment {
    columns.push(Column::flex("教师评语"));
  }
  let mut table = Table::new(&columns);
  for s in &list {
    let facts = submission_facts(s);
    let mut version = facts.version.to_owned();
    if s["can_retract"] == true {
      version.push_str(" · 可撤回");
    }
    let color = if facts.score.is_some() {
      Emphasis::Green
    } else {
      Emphasis::Plain
    };
    let mut row = vec![
      Cell::new(text(s, "id")),
      Cell::new(facts.time),
      Cell::new(version),
      Cell::emphasized(facts.score.clone().unwrap_or_else(|| "—".to_owned()), color),
      Cell::new(facts.uploads.len().to_string()),
      Cell::new(facts.comment),
    ];
    if has_comment {
      row.push(Cell::new(facts.instructor_comment));
    }
    table.push(row);
  }
  table
}

async fn assignments(
  client: &LmsClient,
  command: &AssignmentCommand,
  codes: &codes::Shared,
  as_json: bool,
  view: View,
) -> Result<()> {
  match command {
    AssignmentCommand::List {
      course_id,
      pending,
      all,
      include_submitted,
    } => {
      // Unfinished (unsubmitted) homework is the default; `--pending` is kept for older scripts.
      let pending_only = !*include_submitted || *pending;
      let (list, hidden) = assignment_list(client, *course_id, pending_only, *all).await?;
      remember(codes, Kind::Homework, ids_of(&list)?);
      if as_json {
        json_output(&list)?;
      } else if view.aligned {
        print_list(
          assignment_table(&list, course_id.is_none(), chrono::Utc::now()),
          Kind::Homework,
          view,
          if pending_only {
            "没有未完成的作业。"
          } else {
            "没有作业。"
          },
        );
        if hidden > 0 {
          println!(
            "{}",
            note(
              &[
                &format!("已隐藏 {hidden} 项已提交作业"),
                "加 --include-submitted 可查看",
              ],
              view.style,
              view.width
            )
          );
        }
      } else {
        if course_id.is_none() {
          print!("课程 ID\t课程名称\t");
        }
        println!("作业 ID\t提交状态\t截止时间（北京时间）\t标题");
        for a in list {
          let status = if a["submitted"] == true {
            "已提交"
          } else {
            "未提交"
          };
          let end = model::deadline(&a);
          if course_id.is_none() {
            print!(
              "{}\t{}\t",
              text(&a, "course_id"),
              terminal_text(&text(&a, "course_name"))
            );
          }
          println!(
            "{}\t{}\t{}\t{}",
            text(&a, "id"),
            status,
            model::beijing_time(end),
            terminal_text(&text(&a, "title"))
          );
        }
      }
    }
    AssignmentCommand::Show { activity_id } => {
      let (a, submitted) = client.assignment_with_submission(*activity_id).await?;
      if as_json {
        json_output(&json!({"activity":a,"my_submission":submitted}))?;
      } else if view.aligned {
        // Both terminal entry points use the same labelled detail view.
        print!("{}", assignment_detail(&a, &submitted, *activity_id, view));
      } else {
        let (_, emphasis) = assignment_status(&a, chrono::Utc::now());
        let due =
          deadline_emphasis(emphasis).paint(view.style, &model::beijing_time(model::deadline(&a)));
        println!(
          "{}  [{}]\n{}：{}\n{}：{}",
          view.style.bold(&terminal_text(&text(&a, "title"))),
          activity_id,
          view.style.bold("开始"),
          model::beijing_time(&a["start_time"]),
          view.style.bold("截止"),
          due
        );
        println!(
          "\n{}：\n{}",
          view.style.bold("题目"),
          model::plain_html(a["data"]["description"].as_str().unwrap_or(""))
            .lines()
            .map(terminal_text)
            .collect::<Vec<_>>()
            .join("\n")
        );
        println!("\n{}：", view.style.bold("题目附件"));
        if let Some(uploads) = a["uploads"].as_array() {
          for u in uploads {
            println!("  {}  {}", text(u, "id"), terminal_text(&text(u, "name")));
          }
        }
        println!(
          "\n{}：",
          view.style.bold("我的提交（含附件/评分/教师评语）")
        );
        json_output(&submitted)?;
      }
    }
    AssignmentCommand::History { activity_id } => {
      let history = client.submission_history(*activity_id).await?;
      if as_json || !view.aligned {
        json_output(&history)?;
      } else {
        print_table(&submission_table(&history), view, "没有提交记录。");
      }
    }
    AssignmentCommand::Submit {
      activity_id,
      files,
      upload_ids,
      comment,
      comment_file,
      dry_run,
      yes,
    } => {
      let comment = if let Some(path) = comment_file {
        std::fs::read_to_string(path).context("无法读取提交说明")?
      } else {
        comment.clone().unwrap_or_default()
      };
      ensure!(
        !files.is_empty() || !upload_ids.is_empty() || !comment.trim().is_empty(),
        "请提供 --file、--upload-id 或 --comment；不能提交空作业"
      );
      ensure!(upload_ids.iter().all(|x| *x > 0), "附件 ID 必须大于 0");
      // Validate all local files before allocating or uploading any server resource.
      for path in files {
        validate_file(path)?;
      }
      let a = client.assignment(*activity_id).await?;
      check_assignment(&a)?;
      let plan = json!({"dry_run":dry_run,"activity_id":activity_id,"title":a["title"],"course_id":a["course_id"],
                "deadline":model::deadline(&a),"existing_submission_count":a["user_submit_count"],
                "local_files":files,"upload_ids":upload_ids,"comment":comment,
                "note":"本次附件列表独立于历史提交，不会自动合并上一版附件"});
      if *dry_run {
        json_output(&plan)?;
        return Ok(());
      }
      eprintln!(
        "{}：{} [{}]；本地附件 {} 个，已有附件 {} 个。",
        view.style.bold_yellow("即将正式提交"),
        terminal_text(&text(&a, "title")),
        activity_id,
        files.len(),
        upload_ids.len()
      );
      eprintln!(
        "{}：{}；每次提交是独立版本，不会自动附带上一版附件。",
        view.style.dim("已有提交次数"),
        text(&a, "user_submit_count")
      );
      if !*yes {
        ensure!(
          io::stdin().is_terminal(),
          "非交互模式拒绝提交：先使用 --dry-run 确认，再显式添加 --yes"
        );
        let answer = line_prompt(&format!("输入作业 ID {activity_id} 确认（其他输入取消）："))?;
        ensure!(
          answer == activity_id.to_string(),
          "已取消，未上传/提交任何文件"
        );
      }
      let mut ids = upload_ids.clone();
      for file in files {
        let result = client.upload(file).await?;
        let id = result["id"].as_u64().context("上传缺少 ID")?;
        eprintln!("附件上传完成：{id}");
        ids.push(id);
      }
      let payload = Submission::new(comment, ids);
      let receipt = client.submit(*activity_id, &payload).await.context(
        "正式提交未能确认成功；请先用 hw 或 his 查看提交记录，或在网站核对，避免重复提交",
      )?;
      if as_json {
        json_output(&receipt)?;
      } else {
        println!(
          "{}。提交回执 ID：{}",
          view.style.green("作业提交成功"),
          text(&receipt["submission"], "id")
        );
        println!(
          "{}",
          view
            .style
            .dim(&format!("可运行 xjtulms hw {activity_id} 核对。"))
        );
      }
    }
  }
  Ok(())
}

fn material_table(files: &[model::Material]) -> Table {
  let mut table = Table::new(&[
    Column::left("文件 ID").tone(Tone::Cyan),
    Column::right("大小"),
    Column::flex("文件名"),
  ]);
  for file in files {
    table.push(vec![
      Cell::new(file.id.to_string()),
      Cell::new(human_bytes(file.size)),
      Cell::new(terminal_text(&file.name)),
    ]);
  }
  table
}

fn recording_table(activities: &[Value]) -> Table {
  let mut table = Table::new(&[
    Column::left("录像活动 ID").tone(Tone::Cyan),
    Column::left("开始时间（北京时间）").tone(Tone::Magenta),
    Column::flex("标题"),
  ]);
  for a in activities {
    table.push(vec![
      Cell::new(text(a, "id")),
      Cell::new(model::beijing_time(&a["start_time"])),
      Cell::new(terminal_text(&text(a, "title"))),
    ]);
  }
  table
}

fn validate_file(path: &Path) -> Result<()> {
  let meta = std::fs::metadata(path).with_context(|| format!("无法读取文件 {}", path.display()))?;
  ensure!(
    meta.is_file() && meta.len() > 0,
    "文件不是非空普通文件：{}",
    path.display()
  );
  ensure!(
    path.file_name().and_then(|n| n.to_str()).is_some(),
    "文件名必须为 UTF-8"
  );
  std::fs::File::open(path).context("上传文件没有读取权限")?;
  Ok(())
}

async fn materials(
  client: &LmsClient,
  command: &MaterialCommand,
  codes: &codes::Shared,
  as_json: bool,
  view: View,
) -> Result<()> {
  match command {
    MaterialCommand::List { course_id } => {
      let course = *course_id;
      let list = model::materials(&client.activities(course).await?);
      codes::lock(codes).set_materials(course, list.iter().map(|file| file.id).collect());
      if as_json {
        json_output(&list)?;
      } else if view.aligned {
        print_list(material_table(&list), Kind::Material, view, "没有课件。");
      } else {
        println!("文件 ID\t字节数\t文件名");
        for file in list {
          println!("{}\t{}\t{}", file.id, file.size, terminal_text(&file.name));
        }
      }
    }
    MaterialCommand::Download {
      course_id,
      id,
      output,
      overwrite,
      ..
    } => {
      download_course_materials(client, *course_id, *id, output, *overwrite, as_json, view).await?;
    }
  }
  Ok(())
}

async fn download_course_materials(
  client: &LmsClient,
  course_id: u64,
  id: Option<u64>,
  output: &Path,
  overwrite: bool,
  as_json: bool,
  view: View,
) -> Result<()> {
  let mut files = model::materials(&client.activities(course_id).await?);
  if let Some(id) = id {
    files.retain(|file| file.id == id);
  }
  ensure!(!files.is_empty(), "未找到课件，请先运行 m 课程ID");
  download_materials(
    client,
    files.into_iter().map(|f| (f.id, f.name)),
    &output.join(course_id.to_string()),
    overwrite,
    as_json,
    view,
  )
  .await
}

async fn download_materials(
  client: &LmsClient,
  files: impl IntoIterator<Item = (u64, String)>,
  directory: &Path,
  overwrite: bool,
  as_json: bool,
  view: View,
) -> Result<()> {
  let mut results = Vec::new();
  let mut failed = Vec::new();
  for (id, name) in files {
    let path = directory.join(format!("{id}-{}", safe_filename(&name)));
    let result = async {
      ensure!(
        overwrite || !path.try_exists()?,
        "文件已存在，使用 --overwrite 覆盖"
      );
      let url = client.file_url(id).await?;
      download(&client.http, url, &path, overwrite, as_json).await
    }
    .await;
    match result {
      Ok(d) => {
        if !as_json {
          println!("{}：{}", view.style.green("已下载"), d.path.display());
        }
        results.push(d);
      }
      Err(e) => {
        eprintln!("课件 {} 下载失败：{e:#}", id);
        failed.push(json!({"id":id,"error":format!("{e:#}")}));
      }
    }
  }
  if as_json {
    json_output(&json!({"downloaded":results,"failed":failed}))?;
  }
  ensure!(failed.is_empty(), "{} 个课件未下载成功", failed.len());
  Ok(())
}

fn source_table(sources: &[Value]) -> Table {
  let mut table = Table::new(&[
    Column::left("机位 ID").tone(Tone::Cyan),
    Column::left("画面"),
    Column::right("大小"),
    Column::left("静音"),
    Column::left("最佳音轨"),
    Column::left("可下载"),
  ]);
  let flag = |v: &Value| match v.as_bool() {
    Some(true) => "是",
    Some(false) => "否",
    None => "—",
  };
  for source in sources {
    let track = match source["label"].as_str() {
      Some("ENCODER") => "电脑/PPT",
      Some("INSTRUCTOR") => "老师",
      Some(other) => other,
      None => "—",
    };
    table.push(vec![
      Cell::new(terminal_text(&text(source, "id"))),
      Cell::new(terminal_text(track)),
      Cell::new(
        source["size"]
          .as_u64()
          .map_or_else(|| "—".to_owned(), human_bytes),
      ),
      Cell::new(flag(&source["mute"])),
      Cell::new(flag(&source["is_best_audio"])),
      Cell::new(flag(&source["downloadable"])),
    ]);
  }
  table
}

async fn safe_sources(client: &LmsClient, id: u64) -> Result<Vec<Value>> {
  Ok(client.recording_sources(id).await?.iter().map(|v| json!({
    "id":v["id"], "label":v["label"], "size":v["size"], "mute":v["mute"],
    "is_best_audio":v["is_best_audio"], "downloadable":v["download_url"].as_str().is_some_and(|s| !s.is_empty())
  })).collect())
}

async fn recording_detail(client: &LmsClient, id: u64, as_json: bool, view: View) -> Result<()> {
  let a = client.activity(id).await?;
  ensure!(
    a["type"] == "lesson",
    "该活动不是课程录像，请使用 v 列表中的录像 ID"
  );
  let sources = safe_sources(client, id).await?;
  let activity = json!({"id": id, "course_id": a["course_id"], "title":a["title"], "start_time":a["start_time"], "end_time":a["end_time"]});
  if as_json {
    return json_output(&json!({"activity":activity, "sources":sources}));
  }
  println!(
    "{}  [{id}]",
    view.style.bold(&terminal_text(&text(&a, "title")))
  );
  println!("课程 ID  {}", text(&a, "course_id"));
  println!(
    "开始  {}\n结束  {}",
    model::beijing_time(&a["start_time"]),
    model::beijing_time(&a["end_time"])
  );
  print_table(&source_table(&sources), view, "没有可用机位。");
  Ok(())
}

async fn recordings(
  client: &LmsClient,
  command: &RecordingCommand,
  codes: &codes::Shared,
  as_json: bool,
  view: View,
) -> Result<()> {
  match command {
    RecordingCommand::List { course_id } => {
      let list: Vec<_> = client
        .activities(*course_id)
        .await?
        .into_iter()
        .filter(|a| a["type"] == "lesson")
        .collect();
      remember(codes, Kind::Recording, ids_of(&list)?);
      if as_json {
        json_output(&list)?;
      } else if view.aligned {
        print_list(recording_table(&list), Kind::Recording, view, "没有录像。");
      } else {
        println!("录像活动 ID\t开始时间（北京时间）\t标题");
        for a in list {
          println!(
            "{}\t{}\t{}",
            text(&a, "id"),
            model::beijing_time(&a["start_time"]),
            terminal_text(&text(&a, "title"))
          );
        }
      }
    }
    RecordingCommand::Sources { lesson_id } => {
      let safe = safe_sources(client, *lesson_id).await?;
      if as_json || !view.aligned {
        json_output(&safe)?;
      } else {
        print_table(&source_table(&safe), view, "没有可用机位。");
      }
    }
    RecordingCommand::Download {
      lesson_id,
      track,
      output,
      overwrite,
    } => {
      let activity = client.activity(*lesson_id).await?;
      ensure!(
        activity["type"] == "lesson",
        "请使用 recordings list 返回的录像活动 ID，而不是直播 ID"
      );
      download_recording(client, &activity, *track, output, *overwrite, as_json, view).await?;
    }
  }
  Ok(())
}

async fn download_recording(
  client: &LmsClient,
  activity: &Value,
  track: Track,
  output: &Path,
  overwrite: bool,
  as_json: bool,
  view: View,
) -> Result<()> {
  let lesson_id = activity["id"].as_u64().context("录像活动缺少 ID")?;
  let videos: Vec<_> = client
    .recording_sources(lesson_id)
    .await?
    .into_iter()
    .filter(|v| track.matches(v))
    .collect();
  ensure!(
    !videos.is_empty(),
    "没有找到所选机位；用 v 录像ID 查看可用机位"
  );
  let mut results = Vec::new();
  for video in videos {
    let url = video["download_url"]
      .as_str()
      .filter(|s| !s.is_empty())
      .context("平台未提供该机位的下载链接，可能未授权下载")?;
    let url = url::Url::parse(url)?;
    ensure!(
      url.path().to_ascii_lowercase().ends_with(".mp4"),
      "当前支持 RMS 提供的 MP4 下载；该流不是 MP4，不会尝试破解 DRM 或把播放列表保存为 MP4"
    );
    let title = safe_filename(&text(activity, "title"));
    let label = safe_filename(&text(&video, "label"));
    let path = output
      .join(lesson_id.to_string())
      .join(safe_filename(&format!(
        "{lesson_id}-{}-{label}-{title}.mp4",
        text(&video, "id")
      )));
    let result = download(&client.http, url, &path, overwrite, as_json).await?;
    if !as_json {
      println!("{}：{}", view.style.green("已下载"), result.path.display());
    }
    results.push(result);
  }
  if as_json {
    json_output(&results)?;
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
  };

  #[tokio::test]
  async fn course_overview_populates_both_lists_and_routes_navigation() {
    let server = MockServer::start().await;
    for (url, body) in [
      (
        "/api/my-courses",
        json!({"courses":[{"id":12,"name":"示例课"}]}),
      ),
      (
        "/api/courses/12/homework-activities",
        json!({"homework_activities":[{"id":3,"submitted":true},{"id":4,"submitted":false}],"total":2}),
      ),
      (
        "/api/courses/12/activities",
        json!({"activities":[{"id":5,"type":"material","uploads":[{"id":6,"name":"笔记.pdf"}]},{"id":7,"type":"lesson"}]}),
      ),
      (
        "/api/activities/4",
        json!({"id":4,"type":"homework","course_id":12}),
      ),
      (
        "/api/course/activities/4/students/42/submission",
        Value::Null,
      ),
      (
        "/api/activities/7",
        json!({"id":7,"type":"lesson","title":"录像一"}),
      ),
      ("/api/uploads/6/url", json!({"url":"/file"})),
    ] {
      Mock::given(method("GET"))
        .and(path(url))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;
    }
    Mock::given(path("/file"))
      .respond_with(ResponseTemplate::new(200).set_body_bytes(b"test"))
      .expect(1)
      .mount(&server)
      .await;
    Mock::given(path("/api/lessons/7/player-url"))
      .respond_with(ResponseTemplate::new(403))
      .expect(2)
      .mount(&server)
      .await;
    let client = LmsClient::for_test(server.uri().parse().unwrap(), 42).unwrap();
    let lists = codes::Shared::default();
    let parse = |args: &[&str]| {
      shortcuts::parse(args.iter().map(Into::into).collect(), None, Some(&lists))
        .unwrap()
        .command
    };
    for args in [
      &["c", "--all"][..],
      &["c", "c0"],
      &["hw", "h0"],
      &["hw", "12"],
      &["v", "c0"],
    ] {
      execute(&client, &parse(args), true, View::PLAIN, &lists)
        .await
        .unwrap();
    }
    for (code, id) in [("h0", 4), ("m0", 6), ("v0", 7)] {
      assert_eq!(codes::parse(code, Some(&lists)).unwrap().id, id);
    }
    assert!(codes::parse("h1", Some(&lists)).is_err());
    let dir = tempfile::tempdir().unwrap();
    let cmd = parse(&["d", "m0", "-o", dir.path().to_str().unwrap()]);
    execute(&client, &cmd, true, View::PLAIN, &lists)
      .await
      .unwrap();
    assert_eq!(
      std::fs::read(dir.path().join("12/6-笔记.pdf")).unwrap(),
      b"test"
    );
    for args in [["v", "v0"], ["d", "v0"]] {
      let error = execute(&client, &parse(&args), true, View::PLAIN, &lists)
        .await
        .unwrap_err();
      assert!(error.to_string().contains("403"));
    }
  }

  #[tokio::test]
  async fn uncached_numeric_targets_use_lms_namespaces_not_id_size() {
    let server = MockServer::start().await;
    Mock::given(path("/api/my-courses"))
      .respond_with(ResponseTemplate::new(200).set_body_json(json!({"courses":[{"id":999999}]})))
      .expect(3)
      .mount(&server)
      .await;
    let client = LmsClient::for_test(server.uri().parse().unwrap(), 42).unwrap();
    let lists = codes::Shared::default();
    for (n, activity, expected) in [
      ("999999", Kind::Recording, Kind::Course),
      ("2", Kind::Homework, Kind::Homework),
      ("3", Kind::Recording, Kind::Recording),
    ] {
      assert_eq!(
        target_kind(&client, n.parse().unwrap(), activity, &lists)
          .await
          .unwrap(),
        expected
      );
    }
    Mock::given(path("/api/activities/6"))
      .respond_with(ResponseTemplate::new(404))
      .mount(&server)
      .await;
    for (url, data) in [
      ("/api/uploads/6", json!({"id":6,"name":"doc.pdf"})),
      ("/api/uploads/6/url", json!({"url":"/bytes"})),
    ] {
      Mock::given(path(url))
        .respond_with(ResponseTemplate::new(200).set_body_json(data))
        .expect(1)
        .mount(&server)
        .await;
    }
    Mock::given(path("/bytes"))
      .respond_with(ResponseTemplate::new(200).set_body_bytes(b"pdf"))
      .expect(1)
      .mount(&server)
      .await;
    let dir = tempfile::tempdir().unwrap();
    let cmd = Cli::try_parse_from(["xjtulms", "d", "6", "-o", dir.path().to_str().unwrap()])
      .unwrap()
      .command;
    execute(&client, &cmd, true, View::PLAIN, &lists)
      .await
      .unwrap();
    assert_eq!(std::fs::read(dir.path().join("6-doc.pdf")).unwrap(), b"pdf");
  }

  #[test]
  fn cli_contracts() {
    use clap::CommandFactory;
    Cli::command().debug_assert();
    assert!(Cli::try_parse_from(["xjtulms", "materials", "download", "1"]).is_err());
    assert!(
      Cli::try_parse_from([
        "xjtulms",
        "materials",
        "download",
        "1",
        "--id",
        "2",
        "--all"
      ])
      .is_err()
    );
    assert!(
      Cli::try_parse_from([
        "xjtulms",
        "login",
        "--cookie-file",
        "cookies",
        "--password-stdin"
      ])
      .is_err()
    );
    assert!(
      Cli::try_parse_from([
        "xjtulms",
        "assignments",
        "submit",
        "1",
        "--comment",
        "answer",
        "--comment-file",
        "x"
      ])
      .is_err()
    );
    assert!(Cli::try_parse_from(["xjtulms", "assignments", "list", "1", "--json"]).is_ok());
  }

  #[test]
  fn assignment_course_id_is_optional() {
    let c = Cli::try_parse_from(["xjtulms", "assignments", "list", "--pending"]).unwrap();
    assert!(matches!(
      c.command,
      Command::Assignments {
        command: AssignmentCommand::List {
          course_id: None,
          pending: true,
          all: false,
          include_submitted: false
        }
      }
    ));
    let c = Cli::try_parse_from(["xjtulms", "homework", "list", "7"]).unwrap();
    assert!(matches!(
      c.command,
      Command::Assignments {
        command: AssignmentCommand::List {
          course_id: Some(7),
          pending: false,
          all: false,
          include_submitted: false
        }
      }
    ));
  }

  #[test]
  fn unfinished_homework_is_the_default() {
    // True when submitted homework is filtered out, i.e. only unfinished homework is listed.
    let pending_only = |args: &[&str]| match Cli::try_parse_from(
      std::iter::once("xjtulms").chain(args.iter().copied()),
    )
    .unwrap()
    .command
    {
      Command::Assignments {
        command:
          AssignmentCommand::List {
            pending,
            include_submitted,
            ..
          },
      } => !include_submitted || pending,
      _ => panic!("not an assignment list"),
    };
    let unfinished: [&[&str]; 4] = [
      &["assignments", "list"],
      &["assignments", "list", "7"],
      &["assignments", "list", "--all"],
      &["assignments", "list", "--pending"],
    ];
    for args in unfinished {
      assert!(pending_only(args), "{args:?}");
    }
    assert!(!pending_only(&[
      "assignments",
      "list",
      "--include-submitted"
    ]));
    // When both are given, the last one wins.
    assert!(!pending_only(&[
      "assignments",
      "list",
      "--pending",
      "--include-submitted"
    ]));
    assert!(pending_only(&[
      "assignments",
      "list",
      "--include-submitted",
      "--pending"
    ]));
  }

  #[tokio::test]
  async fn pending_filter_works_for_all_courses_and_one_course() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
      .and(path("/api/my-courses"))
      .respond_with(
        ResponseTemplate::new(200)
          .set_body_json(json!({"courses":[{"id":7,"name":"课一"},{"id":8,"name":"课二"}]})),
      )
      .expect(2)
      .mount(&s)
      .await;
    for id in [7, 8] {
      Mock::given(method("GET"))
        .and(path(format!("/api/courses/{id}/homework-activities")))
        .respond_with(
          ResponseTemplate::new(200).set_body_json(json!({"homework_activities":[
          {"id":id*10+1,"submitted":true},{"id":id*10+2,"submitted":false}
        ],"total":2})),
        )
        .expect(if id == 7 { 3 } else { 2 })
        .mount(&s)
        .await;
    }
    let c = LmsClient::for_test(s.uri().parse().unwrap(), 42).unwrap();
    // Default: unfinished homework of the current term.
    let (unfinished, hidden) = assignment_list(&c, None, true, true).await.unwrap();
    assert_eq!(hidden, 2);
    assert_eq!(unfinished.len(), 2);
    assert_eq!(unfinished[0]["id"], 72);
    assert_eq!(unfinished[1]["id"], 82);
    assert_eq!(unfinished[0]["course_name"], "课一");
    let (single, hidden) = assignment_list(&c, Some(7), true, false).await.unwrap();
    assert_eq!(single, vec![json!({"id":72,"submitted":false})]);
    assert_eq!(hidden, 1);
    // --include-submitted keeps everything and hides nothing.
    let (everything, hidden) = assignment_list(&c, None, false, true).await.unwrap();
    assert_eq!(everything.len(), 4);
    assert_eq!(hidden, 0);
  }

  fn utc(iso: &str) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339(iso)
      .unwrap()
      .with_timezone(&chrono::Utc)
  }

  fn shown(activity: Value, submitted: Value, width: Option<usize>) -> String {
    assignment_detail(
      &activity,
      &submitted,
      1789493,
      View {
        number_rows: true,
        aligned: true,
        style: Style::PLAIN,
        width,
      },
    )
  }

  fn homework_fixture(deadline: &str) -> Value {
    json!({
      "id":1789493,"course_id":33608,"type":"homework","title":"ch11-File-System-Implementation",
      "start_time":"2026-11-19T04:00:00Z","deadline":deadline,"submitted":false,"user_submit_count":1,
      "data":{"description":"<p>第一题：说明 FAT 的结构。</p><p>第二题：比较位示图。</p>","allow_retract":true},
      "uploads":[{"id":8916062,"name":"ch11.pdf","size":3194630}]
    })
  }

  fn my_submission() -> Value {
    json!({"id":2364509,"submitted_at":"2026-11-26T09:37:55Z","is_latest_version":true,"score":null,
      "comment":"操作系统 ch11 作业","instructor_comment":null,
      "uploads":[{"id":9539582,"name":"作业.pdf","size":1139347}]})
  }

  #[test]
  fn show_in_the_repl_is_labelled_text_not_json() {
    let text = shown(
      homework_fixture("2026-11-26T15:59:00Z"),
      my_submission(),
      None,
    );
    assert!(text.starts_with("ch11-File-System-Implementation  [1789493]\n"));
    assert!(text.contains("\n状态  已提交 · 提交 1 次 · 可撤回\n"));
    assert!(text.contains("\n开始  2026-11-19 12:00:00 +08:00\n"));
    assert!(text.contains("\n截止  2026-11-26 23:59:00 +08:00\n"));
    assert!(text.contains("\n题目\n  第一题：说明 FAT 的结构。\n  第二题：比较位示图。\n"));
    assert!(text.contains("\n题目附件\n  8916062  ch11.pdf  (3.05 MB)\n"));
    assert!(text.contains("\n我的提交\n  #2364509  2026-11-26 17:37:55 +08:00  最新版本\n"));
    assert!(text.contains("\n  说明  操作系统 ch11 作业\n"));
    assert!(text.contains("\n  附件  9539582  作业.pdf  (1.09 MB)\n"));
    assert!(text.contains("\n  评分  尚未评阅\n"));
    assert!(text.ends_with("\n完整数据：hw 1789493 --json\n"));
    assert!(!text.contains("教师评语"));
    assert!(!text.contains('{'), "no raw JSON in the REPL view");
    // A score and a teacher comment replace "尚未评阅" and widen the labels.
    let mut graded = my_submission();
    graded["score"] = json!(95);
    graded["instructor_comment"] = json!("<p>写得很好</p>");
    let text = shown(homework_fixture("2026-11-26T15:59:00Z"), graded, None);
    assert!(text.contains("\n状态  已提交 · 得分 95 · 提交 1 次 · 可撤回\n"));
    assert!(text.contains("\n  评分      95\n"));
    assert!(text.contains("\n  教师评语  写得很好\n"));
  }

  #[test]
  fn show_without_a_submission_says_so_and_keeps_the_deadline_urgency() {
    // A far-away deadline is never urgent, whatever the day the test runs on.
    let text = shown(homework_fixture("2099-01-01T15:59:00Z"), Value::Null, None);
    assert!(text.contains("\n状态  未提交\n"));
    assert!(text.contains("\n我的提交\n  尚未提交\n"));
    assert!(!text.contains("（无文字说明，题目见附件）"));
    assert!(!text.contains('#'), "no submission header");
    // An empty statement and no attachment are said in words instead of left blank.
    let mut bare = homework_fixture("2099-01-01T15:59:00Z");
    bare["data"]["description"] = json!("");
    bare["uploads"] = json!([]);
    let text = shown(bare, Value::Null, None);
    assert!(text.contains("\n题目\n  （无文字说明，题目见附件）\n"));
    assert!(text.contains("\n题目附件\n  无\n"));
  }

  #[test]
  fn show_fits_a_narrow_terminal() {
    let text = shown(
      homework_fixture("2026-11-26T15:59:00Z"),
      my_submission(),
      Some(30),
    );
    for line in text.lines() {
      assert!(line.width() <= 29, "{line} is {} columns", line.width());
    }
    assert!(text.lines().any(|line| line == "[1789493]"));
    // The problem statement is kept whole when its lines fit.
    assert!(text.contains("\n题目\n  第一题：说明 FAT 的结构。\n"));
  }

  #[test]
  fn history_in_the_repl_is_a_table_newest_first() {
    let history = json!({"list":[
      {"id":1,"submitted_at":"2026-10-15T13:49:54Z","is_latest_version":false,"score":85,"uploads":[{"id":7,"name":"a.jpg","size":10}],"comment":"第一次"},
      {"id":2,"submitted_at":"2026-11-26T09:37:55Z","is_latest_version":true,"can_retract":true,"score":null,"uploads":[],"comment":"","instructor_comment":"<p>很好</p>"}
    ]});
    let plain = submission_table(&history).render(Style::PLAIN, None);
    let lines: Vec<&str> = plain.lines().collect();
    assert_eq!(lines.len(), 4);
    assert!(lines[0].starts_with("提交 ID  提交时间（北京时间）"));
    assert!(lines[0].ends_with("说明    教师评语"));
    assert!(lines[2].starts_with("2 ") && lines[2].contains("最新版本 · 可撤回"));
    assert!(lines[2].contains("很好"));
    assert!(lines[3].starts_with("1 ") && lines[3].contains("历史版本"));
    assert!(lines[3].contains("85") && lines[3].contains("第一次"));
    // Without a teacher comment the column is left out; the score column still lines up.
    let quiet = json!({"list":[{"id":3,"submitted_at":"2026-11-01T00:00:00Z","score":null,"uploads":[],"comment":"x"}]});
    let plain = submission_table(&quiet).render(Style::PLAIN, None);
    let lines: Vec<&str> = plain.lines().collect();
    assert!(lines[0].ends_with("附件数  说明") && lines[2].ends_with("0  x"));
    // Numbers are right-aligned: the value ends where its header ends (the last occurrence,
    // since the date holds digits too).
    let end_of = |line: &str, needle: &str| {
      line
        .rfind(needle)
        .map_or(usize::MAX, |i| line[..i].width() + needle.width())
    };
    assert_eq!(end_of(lines[2], "—"), end_of(lines[0], "得分"));
    assert_eq!(end_of(lines[2], "0"), end_of(lines[0], "附件数"));
    let empty = submission_table(&json!({})).render(Style::PLAIN, None);
    assert_eq!(empty.lines().count(), 2);
    // Color is added after the cut: the layout of a colored table is the same.
    let colored = submission_table(&history).render(Style::COLOR, Some(60));
    assert!(colored.contains("\x1b[1;36m2\x1b[0m") && colored.contains("\x1b[32m85\x1b[0m"));
  }

  #[test]
  fn sizes_and_scores_are_read_from_numbers_or_strings() {
    assert_eq!(human_bytes(0), "0 B");
    assert_eq!(human_bytes(1536), "1.50 KB");
    assert_eq!(human_bytes(3_194_630), "3.05 MB");
    assert_eq!(score_text(&json!(null)), None);
    assert_eq!(score_text(&json!("")), None);
    assert_eq!(score_text(&json!(" 99 ")), Some("99".to_owned()));
    assert_eq!(score_text(&json!(98.5)), Some("98.5".to_owned()));
  }

  #[test]
  fn unfinished_homework_is_highlighted_by_urgency() {
    let now = utc("2026-11-26T08:00:00Z");
    let homework = |submitted: bool, deadline: Option<&str>| json!({"submitted": submitted, "deadline": deadline});
    assert_eq!(
      assignment_status(&homework(false, Some("2026-11-25T15:59:00Z")), now),
      ("未提交", Emphasis::Red)
    );
    assert_eq!(
      assignment_status(&homework(false, Some("2026-11-29T08:00:00Z")), now),
      ("未提交", Emphasis::Yellow)
    );
    // One second past the three-day window is no longer "due soon".
    assert_eq!(
      assignment_status(&homework(false, Some("2026-11-29T08:00:01Z")), now),
      ("未提交", Emphasis::Plain)
    );
    assert_eq!(
      assignment_status(&homework(false, None), now),
      ("未提交", Emphasis::Plain)
    );
    assert_eq!(
      assignment_status(&homework(true, Some("2026-11-01T15:59:00Z")), now),
      ("已提交", Emphasis::Green)
    );
    assert_eq!(deadline_emphasis(Emphasis::Green), Emphasis::Plain);
    assert_eq!(deadline_emphasis(Emphasis::Red), Emphasis::Red);
  }

  #[test]
  fn assignment_table_is_aligned_and_names_a_course_once() {
    let list = vec![
      json!({"id":1,"course_id":7,"course_name":"课一","submitted":false,"deadline":"2026-12-25T15:59:00Z","title":"网络协议\n作业"}),
      json!({"id":2,"course_id":7,"course_name":"课一","submitted":false,"deadline":"2026-11-20T15:59:00Z","title":"第二章作业"}),
      json!({"id":3,"course_id":8,"course_name":"计算机组成原理","submitted":true,"deadline":"2026-11-01T15:59:00Z","title":"第一章作业"}),
    ];
    let table = assignment_table(&list, true, utc("2026-11-26T08:00:00Z"));
    let plain = table.render(Style::PLAIN, None);
    let colored = table.render(Style::COLOR, None);
    // Color never changes the layout: dropping the escape sequences gives the plain table.
    let strip = |text: &str| {
      let mut out = String::new();
      for (i, part) in text.split('\x1b').enumerate() {
        if i == 0 {
          out.push_str(part);
        } else {
          out.push_str(part.split_once('m').map_or("", |(_, rest)| rest));
        }
      }
      out
    };
    assert_eq!(strip(&colored), plain);
    assert!(colored.contains("\x1b[1;31m未提交\x1b[0m"));
    assert!(colored.contains("\x1b[32m已提交\x1b[0m"));
    let lines: Vec<&str> = plain.lines().collect();
    assert_eq!(lines.len(), 5, "header, rule and three one-line rows");
    assert!(lines[2].contains("网络协议 作业"));
    assert_eq!(plain.matches("课一").count(), 1);
    // Display column at which `needle` starts.
    let column =
      |line: &str, needle: &str| line.find(needle).map_or(usize::MAX, |i| line[..i].width());
    let status = column(lines[0], "提交状态");
    assert_eq!(column(lines[2], "未提交"), status);
    assert_eq!(column(lines[3], "未提交"), status);
    assert_eq!(column(lines[4], "已提交"), status);
    assert_eq!(
      column(lines[2], "网络协议 作业"),
      column(lines[4], "第一章作业")
    );
    // Without course columns the first column is the assignment ID.
    let mut single = assignment_table(&list, false, utc("2026-11-26T08:00:00Z"));
    assert!(single.render(Style::PLAIN, None).starts_with("作业 ID"));
    single.number_rows("操作码", Kind::Homework.prefix());
    let single = single.render(Style::PLAIN, None);
    // The first column is the operation code: the row number of the list.
    assert!(
      single
        .lines()
        .next()
        .unwrap()
        .starts_with("操作码  作业 ID")
    );
    assert!(single.lines().nth(2).unwrap().starts_with("    h0  1 "));
    assert!(single.lines().nth(4).unwrap().starts_with("    h2  3 "));
    let codes: Vec<_> = single
      .lines()
      .skip(2)
      .map(|line| line.split_whitespace().next().unwrap())
      .collect();
    assert_eq!(codes, ["h0", "h1", "h2"]);
  }

  #[test]
  fn notes_take_one_line_or_one_line_per_part() {
    let parts = ["已隐藏 17 项已提交作业", "加 --include-submitted 可查看"];
    let wide = note(&parts, Style::PLAIN, Some(80));
    assert_eq!(
      wide,
      "已隐藏 17 项已提交作业；加 --include-submitted 可查看"
    );
    assert_eq!(wide, note(&parts, Style::PLAIN, None));
    let narrow = note(&parts, Style::PLAIN, Some(40));
    assert_eq!(
      narrow,
      "已隐藏 17 项已提交作业\n加 --include-submitted 可查看"
    );
    assert!(narrow.lines().all(|l| l.width() <= 39));
    let tiny = note(&parts, Style::PLAIN, Some(12));
    assert_eq!(tiny.lines().count(), 2);
    assert!(tiny.lines().all(|l| l.width() <= 11 && l.ends_with('…')));
    let colored = note(&parts, Style::COLOR, Some(80));
    assert!(colored.starts_with("\x1b[2m") && colored.ends_with("\x1b[0m"));
  }

  #[test]
  fn assignment_table_fits_a_narrow_terminal() {
    let list = vec![json!({
      "id": 1789493,
      "course_id": 33608,
      "course_name": "操作系统原理I",
      "submitted": false,
      "deadline": "2026-11-26T15:59:00Z",
      "title": "ch11-File-System-Implementation",
    })];
    let table = assignment_table(&list, true, utc("2026-11-26T08:00:00Z"));
    let colored = table.render(Style::COLOR, Some(90));
    let strip = |text: &str| {
      let mut out = String::new();
      for (i, part) in text.split('\x1b').enumerate() {
        if i == 0 {
          out.push_str(part);
        } else {
          out.push_str(part.split_once('m').map_or("", |(_, rest)| rest));
        }
      }
      out
    };
    let plain = strip(&colored);
    assert_eq!(plain, table.render(Style::PLAIN, Some(90)));
    assert!(plain.lines().all(|l| l.width() <= 90));
    assert!(plain.lines().nth(2).unwrap().contains('…'));
    assert!(plain.contains("1789493") && plain.contains("未提交") && plain.contains("23:59"));
    // Without a width the same table is not cut.
    assert!(!table.render(Style::PLAIN, None).contains('…'));
  }

  #[tokio::test]
  async fn dry_run_with_local_file_makes_only_read_requests() {
    let s = MockServer::start().await;
    Mock::given(method("GET"))
      .and(path("/api/activities/1"))
      .respond_with(ResponseTemplate::new(200).set_body_json(
        json!({"id":1,"course_id":7,"type":"homework","is_closed":false,"data":{"mode":"normal"}}),
      ))
      .expect(1)
      .mount(&s)
      .await;
    Mock::given(method("GET"))
      .and(path("/api/courses/7/homework-activities"))
      .respond_with(ResponseTemplate::new(200).set_body_json(
        json!({"homework_activities":[{"id":1,"deadline":"2026-12-01T00:00:00Z"}],"total":1}),
      ))
      .expect(1)
      .mount(&s)
      .await;
    let c = LmsClient::for_test(s.uri().parse().unwrap(), 42).unwrap();
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("answer.txt");
    std::fs::write(&file, "answer").unwrap();
    let cmd = AssignmentCommand::Submit {
      activity_id: 1,
      files: vec![file],
      upload_ids: vec![],
      comment: None,
      comment_file: None,
      dry_run: true,
      yes: true,
    };
    assignments(&c, &cmd, &codes::Shared::default(), true, View::PLAIN)
      .await
      .unwrap();
    assert!(
      s.received_requests()
        .await
        .unwrap()
        .iter()
        .all(|r| r.method == reqwest::Method::GET)
    );
  }

  #[tokio::test]
  async fn bad_local_file_is_rejected_before_any_http_request() {
    let s = MockServer::start().await;
    let c = LmsClient::for_test(s.uri().parse().unwrap(), 42).unwrap();
    let d = tempfile::tempdir().unwrap();
    let cmd = AssignmentCommand::Submit {
      activity_id: 1,
      files: vec![d.path().join("nonexistent")],
      upload_ids: vec![],
      comment: None,
      comment_file: None,
      dry_run: false,
      yes: true,
    };
    assert!(
      assignments(&c, &cmd, &codes::Shared::default(), true, View::PLAIN)
        .await
        .is_err()
    );
    assert!(s.received_requests().await.unwrap().is_empty());
  }
}
