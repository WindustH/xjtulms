# xjtulms

西安交通大学 **思源学堂 2.0** 的 Rust 命令行客户端，目标站点固定为 <https://lms.xjtu.edu.cn/>。

- 统一身份认证登录、会话保存、浏览器 Cookie 导入。
- 查询课程、单门/所有课程的作业列表（默认只看未完成/未提交）、题目、真实截止时间、附件、个人提交历史、评分与教师评语。
- 交互终端可用 `c` 浏览课程、`hw` 浏览作业、`v` 浏览录像、`d` 下载。表格中的 `c0`、`h0`、`m0`、`v0` 可直接用于下一条命令。
- 上传本地文件到个人资源库；通过本地文件或已上传文件 ID **正式提交个人普通作业**。
- 下载单个课件或一门课的全部课件。
- 查询并下载 RMS v5 课程录像，支持电脑/PPT、老师画面两种机位。
- JSON 输出、流式下载、进度条、原子保存、默认禁止覆盖、失败时非零退出。

> 非学校官方客户端。只访问当前账号本来有权访问的资源，不绕过 MFA、验证码、服务端访问控制或 DRM。上传/提交会改变服务器数据，请先用 `--dry-run` 核对。

## 构建与运行

需要 Rust 1.85+（建议当前 stable）和可访问校园服务的网络。使用 rustls，不需要系统 OpenSSL、Python、浏览器驱动或 ffmpeg。

```bash
cd xjtulms
cargo build --release --locked
./target/release/xjtulms --help
```

可选安装到 Cargo 的用户级 bin 目录：

```bash
cargo install --path . --locked
xjtulms --help
```

下面命令假设已安装；未安装时把 `xjtulms` 替换成 `./target/release/xjtulms`。

## REPL：日常使用短命令

```bash
xjtulms repl
```

短命令也可以直接在 shell 运行。交互终端使用同一套表格和作业详情排版。

```bash
xjtulms hw
xjtulms help send
xjtulms hw 67890 --json
```

在 REPL 中可以从课程一路查看作业、课件和录像。下例假设对应列表至少有一项。

```text
lms> c
lms> c c0
lms> hw h0
lms> d m0
lms> v c0
lms> v v0
lms> d v0
```

| 短命令 | 功能 |
|---|---|
| `c [--search 关键词] [--all]` | 查询本学期课程，`--all` 包含历史课程 |
| `c c0` 或 `c 课程ID` | 查看课程名称、学期、未完成作业和课件 |
| `hw` / `hw c0` / `hw 课程ID` | 列出未提交作业，可加 `--include-submitted`；`hw --all` 跨学期 |
| `hw h0` 或 `hw 作业ID` | 查看题目、附件、个人提交和评分 |
| `his h0` / `send h0 -f 文件 --dry-run` | 查看历次提交 / 预览提交 |
| `up 文件` | 上传到个人资源库 |
| `m c0` | 列出课件 |
| `v c0` 或 `v 课程ID` | 列出课程录像 |
| `v v0` 或 `v 录像ID` | 查看录像标题、时间和可用机位 |
| `d m0` / `d v0` / `d c0 --all` | 下载课件、录像或整门课的课件，支持 `-o 目录`，录像可选 `--track` |
| `me` | 登录状态 |
| `login [-u 学号]` / `logout` | 登录 / 删除本机会话 |
| `quiz [课程ID或c0]` | 查询课堂测验，含已结束的测验；不传课程时汇总本学期进行中的课程 |
| `quizzes show 课程ID 测验ID` | 查看起止时间、题数和提交次数；REPL 中可用 `quizzes show c0 t0` |
| `h` / `help` / `?` | 短命令帮助；`h send` 等可查看完整选项 |
| `q` / `quit` / `exit` | 退出 |

- 支持 ↑/↓ 历史命令和行编辑；历史只保存在本次进程的内存里，**不写入磁盘**，登录命令不加入历史。
- Ctrl-D 退出；输入命令时 Ctrl-C 清空当前行，网络操作时 Ctrl-C 取消当前操作并回到提示符。若提交被中断，应先核对服务端记录，不要直接重试。
- 单条命令出错不会退出 REPL，也不会自动重试。仍可使用完整命令，如 `assignments list`。
- 支持 `hw --json`、`--json hw`；也可以 `xjtulms --json repl` 让整个会话默认输出 JSON。通过 `--session-file` 指定的父会话配置会传入每条命令。
- 五类操作码分别从 `c0`、`h0`、`m0`、`v0`、`t0` 开始，各自按最近一次同类列表重新编号。`c c0` 同时更新作业码和课件码。纯数字始终代表真实 ID，一次性命令使用真实 ID。对 `hw` 和 `v`，未在当前列表中识别的数字会先匹配所有已选课程，其他 ID 再按作业或录像查询。两类列表出现相同数字时用带前缀的操作码指定。
- 输入 `h` 查看按课程与作业、课件与录像、账号分组的帮助。宽窗口下，命令、参数和说明按中文显示宽度对齐；窄窗口下，说明另起一行。用 `h send` 查看具体选项。编辑命令时，命令名为青色，选项为蓝色。
- 在终端中，一次性命令和 REPL 都使用对齐表格。ID 为青色，课程名为蓝色，时间为品红色。未提交作业的截止时间已过时标红，三天内到期标黄，已提交标绿。表格较宽时会缩短长文本；在 52 列及以下且表格放不下时，每条记录改为按字段分行显示，保留完整 ID 和标题。`--json` 可查看完整字段。只有 REPL 表格带会话内可用的操作码。
- `hw 作业ID` 按题目、附件、个人提交、评分和教师评语分块显示；`his` 按时间倒序显示历史；`v 录像ID` 显示机位、大小、静音及下载状态。重定向后，课程、作业、课件和录像列表使用制表符，`his` 输出 JSON，`hw 作业ID` 输出文字和提交记录。脚本需要结构化数据时可显式传入 `--json`。
- `NO_COLOR=1` 和 `TERM=dumb` 关闭高亮。管道默认使用纯文本；可用 `CLICOLOR_FORCE=1` 强制使用终端布局，`COLUMNS` 可在没有终端尺寸时指定列数。
- 文件路径或说明包含空格时必须加引号。这里**不是系统 shell**：不执行外部程序，不展开 `~`、`$变量`、管道或重定向；请使用相对路径或完整绝对路径。
- REPL 中 `login` 仍隐藏输入密码，不支持 `login --password-stdin`，避免它吞掉后续命令。
- 可以将短命令逐行从 stdin 传入，例如 `printf 'hw --json\nq\n' | xjtulms repl`。管道模式无提示符；有命令失败时继续执行后续行，最终返回非零退出码。提交仍需明确 `--yes`，不会把下一行当成自动确认。

## 登录和安全

```bash
xjtulms login --username 你的学号
# 密码隐藏输入，不写入配置、不作为命令行参数传递。
xjtulms status
```

脚本可以通过 `XJTULMS_USERNAME`、`XJTULMS_PASSWORD` 或 `login --password-stdin` 提供凭据。**不提供 `--password` 参数**，以免明文密码出现在进程列表和 shell 历史里。例如 Bash 下：

```bash
read -rs -p '密码: ' password; printf '\n'
printf '%s\n' "$password" | xjtulms login --username 你的学号 --password-stdin
unset password
```

会话默认写入系统配置目录，Linux 通常为 `~/.config/xjtulms/session.json`。只保存 **LMS Cookie 和用户 ID**，不保存密码、CAS 全站登录 Cookie 或 RMS 访问令牌。Unix 上会话文件权限为 `0600`，新建配置目录为 `0700`；保存采用临时文件原子替换。

**会话 Cookie 仍是敏感凭据，并非加密保险箱**，不要分享会话文件、Cookie 或包含私人作业信息的 JSON 输出。Windows 上还应检查目录的访问权限。

```bash
# 可用独立会话文件区分账号；不要让不同账号共用同一个文件。
xjtulms --session-file ~/.config/xjtulms/second.json login --username 另一个账号
# 也可设置 XJTULMS_SESSION_FILE

# 仅删除本机会话；不会注销浏览器或其他设备
xjtulms logout
```

### MFA / 验证码 / 登录页面变化

自动登录执行 CAS RSA PKCS#1 v1.5 加密、MFA 检测和表单登录。需要短信、扫码、验证码或额外安全验证时，会明确停止，**不会自动重复尝试密码**。

这时请在浏览器完成登录，然后：

1. 在开发者工具 Network 中选择发往 `https://lms.xjtu.edu.cn/api/...` 的请求。
2. 把请求头的 `Cookie` 值保存为本机文件，只有一行（可以带 `Cookie:` 前缀）。不要把 `Set-Cookie` 响应头当作请求头。
3. 导入并验证：

```bash
chmod 600 /path/to/lms-cookie.txt
xjtulms login --cookie-file /path/to/lms-cookie.txt
# 验证成功后可自行删除原 Cookie 文本文件。
```

也支持 Netscape `cookies.txt`，仅读取 `lms.xjtu.edu.cn` 的有效根路径 Cookie。**Cookie 文件不会由程序自动删除**。

## 课程和作业信息

```bash
xjtulms courses
xjtulms courses --search 操作系统
xjtulms --json courses | jq '.[] | {id, name}'

# 默认本学期正在进行的课程；--all 恢复全部学期的课程/作业
xjtulms courses --all
xjtulms assignments list --all
# 作业列表默认只列未完成（未提交）的；--include-submitted 同时列出已提交的
xjtulms assignments list
xjtulms assignments list --include-submitted
xjtulms --json assignments list | jq '.[] | {course_id, course_name, id, title}'

# 以下数字仅为示例，请替换为查询到的真实 ID。
COURSE_ID=12345
HW_ID=67890

xjtulms assignments list "$COURSE_ID"
xjtulms assignments list "$COURSE_ID" --include-submitted
xjtulms hw "$HW_ID"
xjtulms --json hw "$HW_ID" > homework.json
xjtulms assignments history "$HW_ID"
```

- 课程 ID 可省略：默认先用 `/api/semesters` 的 `is_active` 匹配课程学期 ID，再用北京时间的开课/结课日期筛选（首尾日期均包含，未设结课日期不单独排除课程）。学校未标记当前学期时提示使用 `--all`，不根据月份或最新课程猜测。`courses --all`、`assignments list --all` 均包含历史、未开课及已结课课程。全课程输出增加课程 ID/课程名称列；JSON 仍为数组，各条目补充 `course_id`、`course_name`。传入课程 ID 的原用法和 JSON 格式保持兼容。
- 当前学期和课程列表并行读取。每门课自动翻页，全课程查询最多同时访问 4 门课程，任一课程读取完毕即可开始下一门，结果按课程列表顺序分组。REPL 在同一账号和会话文件下复用 HTTP 连接，每次查询都读取服务端数据。查看个人作业详情时，截止时间和提交记录也会并行读取。若任何课程请求失败，明确报告该课程并非零退出，不把不完整结果冒充“所有作业”。
- 作业列表默认只列**未完成（未提交）**的作业，按 `submitted != true` 判断，`--json` 同样默认过滤；`--include-submitted` 同时列出已提交的，`--pending` 与默认相同（保留兼容）。未提交不保证仍在允许提交的时间范围内。
- `hw 作业ID` 包括题目、题目附件、个人最新提交、附件、分数及教师评语；尚无提交时为 `null` 或上游的空结构。终端默认显示带标签的文本，`--json` 输出完整 JSON。
- `history --json` 保留服务端的提交历史结构。
- 截止时间优先使用作业列表的 `deadline`，而不是简单把详情的 `end_time` 当成截止时间。部分课程的二者不同。
- 人类可读的时间转换为 **北京时间 UTC+8**；`--json` 中保留服务端原始时间。
- `homework` 是 `assignments` 的别名。

## 上传文件与提交作业

**上传文件 ≠ 提交作业。**

```bash
# 只上传到个人资源库，返回 upload ID，不会交作业
xjtulms upload ./报告.pdf

# 先检查提交计划：执行必要的 GET，不上传、不提交
xjtulms assignments submit "$HW_ID" \
  --file ./报告.pdf --file ./源码.zip \
  --comment '本次实验报告与源码' --dry-run

# 正式执行：默认要求再次输入作业 ID 确认
xjtulms assignments submit "$HW_ID" \
  --file ./报告.pdf --file ./源码.zip \
  --comment '本次实验报告与源码'

# 复用已经上传的文件 ID；同样会确认
xjtulms assignments submit "$HW_ID" --upload-id 11111 --upload-id 22222

# 文字说明也可以来自 UTF-8 文件（与 --comment 互斥）
xjtulms assignments submit "$HW_ID" --comment-file ./说明.html --dry-run
```

`--comment` 与网站一样支持 HTML。`--file` 和 `--upload-id` 可多次指定，也可混用。每次提交是独立版本，**不会自动合并上一次提交的附件**；要保留的文件应在本次明确列出。

用于无人值守脚本时，必须显式传 `--yes` 才能跳过确认。建议先单独执行 `--dry-run`。非交互输入且没有 `--yes` 时直接报错。

程序会检查空作业、本地文件、是否开始/截止、提交次数和作业类型。当前主动拒绝小组作业、多选/特殊作业、补交等特殊流程；这些操作请用网页完成，以免影响组员或误用规则。服务端权限检查仍是最终依据。

**上传/提交不会自动重试。** 如果网络在 POST 后中断，可能服务器已经处理。先用 `hw 作业ID` 或 `his 作业ID` 检查 或网页，避免重复提交。若上传成功、提交失败，文件可能仍在个人资源库；日志会显示已完成的 upload ID，可以核对后用 `--upload-id` 复用。程序不会擅自删除资源。

## 下载课件

```bash
xjtulms materials list "$COURSE_ID"

# --id 是文件 upload ID，不是活动 ID
xjtulms d "$COURSE_ID" --id 11111 -o ./downloads
xjtulms d "$COURSE_ID" --all -o ./downloads
```

也可直接运行 `xjtulms d 文件ID`。已知课程时，文件保存到 `<output>/<课程ID>/<文件ID>-<安全文件名>`，避免同名课件互相覆盖。直接传文件 ID 时，若文件信息没有课程 ID，则保存到输出目录下。文件和录像的数字 ID 重合时，用 `d 课程ID --id 文件ID` 或 `d 录像ID --track encoder` 明确选择。

- 通过服务器返回的下载地址下载原文件；若服务端拒绝，报错，不做权限绕过。
- 默认遇到已有文件报错，使用 `--overwrite` 才覆盖。
- 批量下载会继续处理其他课件，并在末尾汇总失败、返回非零退出码。
- `--json` 批量结果为 `{ "downloaded": [...], "failed": [...] }`。

## 下载课程录像

```bash
xjtulms recordings list "$COURSE_ID"

# LESSON_ID 使用上一步的“录像活动 ID”，不是直播 ID / 课程 ID
LESSON_ID=33333
xjtulms v "$LESSON_ID"

# 默认 encoder：电脑/PPT 画面，通常是更合适的音轨
xjtulms d "$LESSON_ID" -o ./recordings
xjtulms d "$LESSON_ID" --track instructor -o ./recordings
xjtulms d "$LESSON_ID" --track all -o ./recordings
```

`v 录像ID` 显示录像详情，并列出机位、大小、是否静音、最佳音轨标记及是否可下载，不输出临时 JWT 或签名下载 URL。老师画面可能被标记 `mute`，请先查看可用机位信息。

每节录像单独保存到 `<output>/<录像活动ID>/`。只使用 RMS 提供的 MP4 下载地址，不会把 m3u8 播放列表误存为 MP4，也不实现 DRM 解密。

课件与录像都以流式写入，内存不会随文件大小线性增长。下载完成前使用同目录临时文件；验证字节数后原子保存。失败时不留下伪装成完整文件的结果，也不破坏已有文件。**当前不支持断点续传**，异常中断后重新下载；强制 kill/断电可能留下 `.xjtulms-*.part` 临时文件，可确认无下载进程后清理。

## 验证与限制

```bash
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

本次开发验证：

| 项目 | 验证情况 |
|---|---|
| Rust CAS 登录及会话复用 | 已连接真实站点验证 |
| 课程、作业列表/详情、个人提交历史 | 已连接真实站点验证 |
| 课件下载 | 实际完整下载一份约 1.7 MB PDF，检查 PDF 文件头 |
| RMS 录像 | 实际完成令牌交换、机位查询，读取 64 KiB 视频片段验证 MP4 文件头；未为测试下载整节大录像 |
| 上传、正式提交 | 按网站实际前端协议实现，并用本地 mock 验证；**未向真实账号上传测试垃圾文件、未提交真实作业** |
| `--dry-run` | 真实站点只读验证；另有 mock 测试保证只产生 GET 请求 |
| 离线自动化 | 覆盖学期匹配、课程日期边界、跨课程汇总与筛选、默认只列未完成作业与 `--include-submitted`、对齐表格、按终端宽度截断、高亮开关与列底色、`hw`/`his` 文本折行、操作码解析、REPL 短命令/错误恢复/引号、分页、RSA、会话权限、提交载荷、S3/本地上传、下载完整性、防覆盖等 |

边界：支持普通个人附件/文字作业，不支持在线测验作答、草稿编辑、小组提交及特殊补交流程。上传支持本地 multipart 和 S3/WRPC，遇到七牛或 CC 专用上传协议会明确报错。录像支持当前 RMS v5 MP4。未实现 WebVPN URL 改写，校外不能直连时需先使用学校支持的网络接入方式。

站点 API 不是稳定的公开 API，后续升级可能需要适配。遇到问题请先看 `--help`，确认登录状态；不要把 Cookie/密码/签名 URL 放进公开 issue。

## 实现与参考

源码分为 `auth`、`session`、`api`、`submission`、`download`、`model`、`style`、`table`、`codes`；CLI 位于 `src/main.rs`，短命令 REPL 位于 `src/repl.rs`，本地接口测试在 `tests/`。

已对照用户提供的两个项目的认证和 LMS 协议：

- [yan-xiaoo/XJTUToolBox](https://github.com/yan-xiaoo/XJTUToolBox)
- [yeliqin666/xjtu-toolbox-android](https://github.com/yeliqin666/xjtu-toolbox-android)

接口路径、参考版本、差异和写操作载荷见 [docs/API.md](docs/API.md)。本项目为独立 Rust 实现，没有引入上述项目的源码或运行时依赖。

课堂测验（独立于普通作业）：`xjtulms quiz`、`xjtulms quiz 33608`、`xjtulms quizzes show 33608 34841`。支持 `--json`；只读学生可见的测验安排，不进入试卷、启动计时或提交答案。
