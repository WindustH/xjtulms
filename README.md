# xjtulms

西安交通大学 **思源学堂 2.0** 的 Rust 命令行客户端，目标站点固定为 <https://lms.xjtu.edu.cn/>。

- 统一身份认证登录、会话保存、浏览器 Cookie 导入。
- 查询课程、单门/所有课程的作业列表（默认只看未完成/未提交）、题目、真实截止时间、附件、个人提交历史、评分与教师评语。
- 简单 REPL，使用 `c`、`hw`、`show`、`send`、`up`、`m`、`vd` 等短命令；列表带操作码（0、1、2…），之后的命令可直接写操作码代替长 ID；在终端里输出为按列高亮的对齐表格，表格随终端宽度自适应，不在终端里折行；`show`、`his` 显示为带标签的文本。
- 上传本地文件到个人资源库；通过本地文件或已上传文件 ID **正式提交个人普通作业**。
- 下载单个课件或一门课的全部课件。
- 查询并下载 RMS v5 课程录像，支持电脑/PPT、老师画面两种机位。
- JSON 输出、流式下载、进度条、原子保存、默认禁止覆盖、失败时非零退出。

> 非学校官方客户端。只访问当前账号本来有权访问的资源，不绕过 MFA、验证码、服务端访问控制或 DRM。上传/提交会改变服务器数据，请先用 `--dry-run` 核对。

## 构建与运行

需要 Rust 1.85+（建议当前 stable）和可访问校园服务的网络。使用 rustls，不需要系统 OpenSSL、Python、浏览器驱动或 ffmpeg。

```bash
cd /home/windy/repo/xjtulms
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
# 本机安装路径也可直接使用：
/home/windy/opt/xjtulms repl
```

进入后，不需要每行写 `xjtulms` 或 `assignments`：

```text
lms> c
lms> hw
lms> hw --include-submitted
lms> hw 12345
lms> show 67890
lms> send 67890 -f "实验 报告.pdf" --dry-run
lms> h
lms> q
```

上述 ID 为示例，使用列表里显示的真实 ID。`hw` 不需要课程 ID，默认只列本学期进行中课程里**未完成（未提交）**的作业；`hw --include-submitted` 同时列出已提交的；`hw --all` 恢复跨学期汇总。

列表最左一列的**操作码**（0、1、2…）可以代替对应的 ID，省得抄长数字：

```text
lms> c
lms> hw 0
lms> show 0
lms> his 0
lms> send 0 -f "实验 报告.pdf" --dry-run
```

| 短命令 | 功能 |
|---|---|
| `c [--search 关键词] [--all]` | 默认本学期进行中的课程；`--all` 包含历史课程 |
| `hw [课程ID 或 --all] [--include-submitted]` | 默认本学期进行中课程里未完成（未提交）的作业；`--include-submitted` 含已提交，`--all` 跨学期 |
| `show 作业ID 或 操作码` | 作业题目、提交、评分与评语（终端里为带标签的文本） |
| `his 作业ID 或 操作码` | 历次提交（终端里为表格，最新在前） |
| `send 作业ID -f 文件` | 上传附件并正式提交；保留二次确认，可加 `--dry-run` |
| `up 文件` | 只上传文件，不提交作业 |
| `m 课程ID` | 课件列表 |
| `md 课程ID --id 文件ID` / `md 课程ID --all` | 下载课件，支持 `-o 目录` |
| `v 课程ID` | 录像列表 |
| `vs 录像ID` | 查看录像机位 |
| `vd 录像ID [--track all]` | 下载录像，支持 `-o 目录` |
| `me` | 登录状态 |
| `login [-u 学号]` / `logout` | 登录 / 删除本机会话 |
| `h` / `help` / `?` | 短命令帮助；`h send` 等可查看完整选项 |
| `q` / `quit` / `exit` | 退出 |

- 支持 ↑/↓ 历史命令和行编辑；历史只保存在本次进程的内存里，**不写入磁盘**，登录命令不加入历史。
- Ctrl-D 退出；输入命令时 Ctrl-C 清空当前行，网络操作时 Ctrl-C 取消当前操作并回到提示符。若提交被中断，应先核对服务端记录，不要直接重试。
- 单条命令出错不会退出 REPL，也不会自动重试。仍可使用完整命令，如 `assignments list`。
- 支持 `hw --json`、`--json hw`；也可以 `xjtulms --json repl` 让整个会话默认输出 JSON。通过 `--session-file` 指定的父会话配置会传入每条命令。
- **操作码**：`c`、`hw`、`m`、`v` 的表格最左一列是 0、1、2…，每次查询后按新结果重新编号，之后的命令可以直接写它（每种编号第一次出现时会有一行暗色提示）：`hw`、`m`、`v` 的课程参数用最近一次 `c` 的编号；`show`、`his`、`send` 的作业参数用最近一次 `hw` 的编号；`md --id` 用最近一次 `m` 的课件编号（`md` 的课程参数仍用 `c` 的）；`vs`、`vd` 用最近一次 `v` 的录像编号。课程、作业、课件、录像四套编号互不影响。不到 1000 的数字一律按操作码解释（真实 ID 都远大于它），没有对应项时报错且不发请求；替换时在 stderr 显示一行暗色的 `操作码 0 → 作业 ID 1789493`。一次性命令和 `--json` 不涉及操作码。
- 终端里的 `show`、`his` 输出带标签的文本而不是原始 JSON：`show` 依次为状态（已提交/未提交、提交次数、能否撤回）、开始与截止时间（按紧迫度着色）、题目（按宽度折行，不截断）、题目附件、我的提交（说明、附件、评分、教师评语），末尾提示 `完整数据：show <作业ID> --json`；`his` 为表格（提交 ID、时间、版本、得分、附件数、说明、教师评语），最新在前。输出到管道、重定向或 `--json` 时仍为原来的 JSON。
- 终端里的 `c`、`hw`、`m`、`v` 输出为对齐表格并带高亮：不同列有各自的底色（ID 列青色、课程名称蓝色、时间列品红色，标题等正文不着色），表头随列加粗着色；未提交且已过截止时间为红色，三天内到期为黄色，已提交为绿色（单元格自身的高亮优先于列底色）。输出到管道或重定向、`--json`、设置 `NO_COLOR=1` 或 `TERM=dumb` 时为纯文本（仍是制表符分隔）；`CLICOLOR_FORCE=1` 可在管道中保留彩色表格。

- 对齐表格不超出终端宽度：每次执行命令前读取当前终端列数（调整窗口后下一条命令即生效）。放不下时先按比例截断长文本列（课程名称、标题、文件名等），极窄的终端再压缩其余列，被截断的内容以 `…` 结尾，因此一行不会在终端中折行；表格因此被截断时，下方会有暗色提示。“已隐藏 N 项已提交作业”这类提示和启动横幅在窄终端里同样按宽度分成多行，不会被终端折行（不到 16 列的终端放不下单个键名，不在此列）。输出不是终端但设置了 `CLICOLOR_FORCE=1` 时，可用 `COLUMNS` 环境变量指定宽度，未指定则不截断。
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
xjtulms assignments show "$HW_ID"
xjtulms --json assignments show "$HW_ID" > homework.json
xjtulms assignments history "$HW_ID"
```

- 课程 ID 可省略：默认先用 `/api/semesters` 的 `is_active` 匹配课程学期 ID，再用北京时间的开课/结课日期筛选（首尾日期均包含，未设结课日期不单独排除课程）。学校未标记当前学期时提示使用 `--all`，不根据月份或最新课程猜测。`courses --all`、`assignments list --all` 均包含历史、未开课及已结课课程。全课程输出增加课程 ID/课程名称列；JSON 仍为数组，各条目补充 `course_id`、`course_name`。传入课程 ID 的原用法和 JSON 格式保持兼容。
- 每门课自动翻页，全课程查询最多同时访问 4 门课程，结果按课程列表顺序分组。若任何课程请求失败，明确报告该课程并非零退出，不把不完整结果冒充“所有作业”。
- 作业列表默认只列**未完成（未提交）**的作业，按 `submitted != true` 判断，`--json` 同样默认过滤；`--include-submitted` 同时列出已提交的，`--pending` 与默认相同（保留兼容）。未提交不保证仍在允许提交的时间范围内。
- `show` 包括题目、题目附件、个人最新提交、附件、分数及教师评语；尚无提交时为 `null` 或上游的空结构。一次性命令和 `--json` 输出 JSON；REPL 在终端里显示为带标签的文本。
- `history` 保留服务端 JSON 结构，展示个人历次提交。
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

**上传/提交不会自动重试。** 如果网络在 POST 后中断，可能服务器已经处理。先检查 `assignments show/history` 或网页，避免重复提交。若上传成功、提交失败，文件可能仍在个人资源库；日志会显示已完成的 upload ID，可以核对后用 `--upload-id` 复用。程序不会擅自删除资源。

## 下载课件

```bash
xjtulms materials list "$COURSE_ID"

# --id 是文件 upload ID，不是活动 ID
xjtulms materials download "$COURSE_ID" --id 11111 -o ./downloads
xjtulms materials download "$COURSE_ID" --all -o ./downloads
```

文件保存到 `<output>/<课程ID>/<文件ID>-<安全文件名>`，避免同名课件互相覆盖。

- 通过服务器返回的下载地址下载原文件；若服务端拒绝，报错，不做权限绕过。
- 默认遇到已有文件报错，使用 `--overwrite` 才覆盖。
- 批量下载会继续处理其他课件，并在末尾汇总失败、返回非零退出码。
- `--json` 批量结果为 `{ "downloaded": [...], "failed": [...] }`。

## 下载课程录像

```bash
xjtulms recordings list "$COURSE_ID"

# LESSON_ID 使用上一步的“录像活动 ID”，不是直播 ID / 课程 ID
LESSON_ID=33333
xjtulms recordings sources "$LESSON_ID"

# 默认 encoder：电脑/PPT 画面，通常是更合适的音轨
xjtulms recordings download "$LESSON_ID" -o ./recordings
xjtulms recordings download "$LESSON_ID" --track instructor -o ./recordings
xjtulms recordings download "$LESSON_ID" --track all -o ./recordings
```

`recordings sources` 输出机位、大小、是否静音、最佳音轨标记及是否可下载，不输出临时 JWT 或签名下载 URL。老师画面可能被标记 `mute`，请先查看可用机位信息。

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
| 离线自动化 | 76 项测试：学期匹配、课程日期边界、跨课程汇总与筛选、默认只列未完成作业与 `--include-submitted`、对齐表格、按终端宽度截断、高亮开关与列底色、`show`/`his` 文本折行、操作码解析、REPL 短命令/错误恢复/引号、分页、RSA、会话权限、提交载荷、S3/本地上传、下载完整性、防覆盖等 |

边界：支持普通个人附件/文字作业，不支持在线测验作答、草稿编辑、小组提交及特殊补交流程。上传支持本地 multipart 和 S3/WRPC，遇到七牛或 CC 专用上传协议会明确报错。录像支持当前 RMS v5 MP4。未实现 WebVPN URL 改写，校外不能直连时需先使用学校支持的网络接入方式。

站点 API 不是稳定的公开 API，后续升级可能需要适配。遇到问题请先看 `--help`，确认登录状态；不要把 Cookie/密码/签名 URL 放进公开 issue。

## 实现与参考

源码分为 `auth`、`session`、`api`、`submission`、`download`、`model`、`style`、`table`、`codes`；CLI 位于 `src/main.rs`，短命令 REPL 位于 `src/repl.rs`，本地接口测试在 `tests/`。

已对照用户提供的两个项目的认证和 LMS 协议：

- [yan-xiaoo/XJTUToolBox](https://github.com/yan-xiaoo/XJTUToolBox)
- [yeliqin666/xjtu-toolbox-android](https://github.com/yeliqin666/xjtu-toolbox-android)

接口路径、参考版本、差异和写操作载荷见 [docs/API.md](docs/API.md)。本项目为独立 Rust 实现，没有引入上述项目的源码或运行时依赖。
