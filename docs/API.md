# 接口与实现说明

## 协议对照来源

以下为协议研究时对照的公开版本；此外使用了当前 LMS 前端实际请求和只读响应验证。没有把个人响应、账号、Cookie 或签名 URL 作为测试 fixture 提交。

- [XJTUToolBox `lms/lms.py`](https://github.com/yan-xiaoo/XJTUToolBox/blob/59b73cf9fc3db85d89389d6670b1e7b2e7e22fa9/lms/lms.py)
- [XJTUToolBox `auth/new_login.py`](https://github.com/yan-xiaoo/XJTUToolBox/blob/59b73cf9fc3db85d89389d6670b1e7b2e7e22fa9/auth/new_login.py)
- [Android `LmsApi.kt`](https://github.com/yeliqin666/xjtu-toolbox-android/blob/942f77d077ae3847d0952c017e2f1f1f087de0c6/shared/data/src/commonMain/kotlin/com/xjtu/toolbox/lms/LmsApi.kt)
- [Android `XJTULogin.kt`](https://github.com/yeliqin666/xjtu-toolbox-android/blob/942f77d077ae3847d0952c017e2f1f1f087de0c6/shared/data/src/commonMain/kotlin/com/xjtu/toolbox/auth/XJTULogin.kt)
- [AstralArtisan/xjtu-lms-downloader](https://github.com/AstralArtisan/xjtu-lms-downloader)：课件 URL 与两路录像下载协议的额外对照。
- LMS 当前页面加载的 `uploadService`、`Upload` 和 `homework submit` 前端模块：**上传/正式提交载荷的主要依据**。前两个项目所查阅的 LMS 模块主要实现信息查询及下载，不能把它们当作上传/提交已验证的证据。

## 登录

1. 从 LMS `/login` 开始跟随 SSO 重定向，保留 Cookie。
2. 只接受 `https://login.xjtu.edu.cn/cas/login` 作为密码表单落点。
3. 解析 `form#fm1` 的隐藏字段，包括 `execution`、`_eventId`，不硬编码动态值。
4. `GET /cas/jwt/publicKey`；CAS 的 PEM 主体可能是一整行 Base64，先解码 DER，再读取 RSA SPKI 公钥。
5. RSA PKCS#1 v1.5 加密密码，Base64 后加 `__RSA__` 前缀。
6. `POST /cas/mfa/detect`：`loginType=passwordLogin`、`username`、加密后的 `password`、`fpVisitorId`。
7. `need=false` 时把 `mfaState` 合入密码表单，POST 到原 CAS URL，跟随回调。
8. 最终必须回到 LMS，且 `/api/profile` 返回有效用户 ID 才保存会话。

需要额外验证时停止，交由用户在浏览器完成，再导入 LMS Cookie。不实现 Android 项目的完整 MFA/Safety Verify/WebVPN 状态机，不自动复用跨应用 CAS Cookie。认证重定向限制在明确的官方主机集合，且不把 URL 参数中的令牌写入网络错误日志。

## LMS 查询

| 用途 | 方法和路径 | 关键结构 |
|---|---|---|
| 本人信息 | `GET /api/profile` | `id`, `name`, `user_no` |
| 课程 | `GET /api/my-courses` | `courses[]`，学期为 `semester.id` |
| 学期 | `GET /api/semesters` | `semesters[]`，`is_active=true` 表示当前学期 |
| 课程活动 | `GET /api/courses/{id}/activities?sub_course_id=0` | `activities[]` |
| 课堂测验列表和详情 | `GET /api/courses/{id}/exam-list?page=N&page_size=50` | `exams[]`, `pages`, `total`；详情在同一可见列表中按测验 ID 查找，不创建答题记录 |
| 作业列表 | `GET /api/courses/{id}/homework-activities?page=N&page_size=50` | `homework_activities[]`, `pages`, `total` |
| 活动详情 | `GET /api/activities/{id}` | `type`, `data`, `uploads` |
| 个人最新提交 | `GET /api/course/activities/{id}/students/{uid}/submission` | 提交对象；不存在可为 404 |
| 个人提交历史 | `GET /api/activities/{id}/students/{uid}/submission_list` | `list[]` |
| 原文件下载地址 | `GET /api/uploads/{id}/url` | `url` |

参考项目对 `/api/my-courses` 使用 POST；本实现使用经真实站点验证可用的 GET。本人信息直接读取经验证的 `/api/profile`，不依赖主页 JS 的全局变量解析。

作业详情接口不保证返回 `deadline`，因此 CLI 会额外查询对应课程的作业列表并合并；优先展示 `deadline`，不存在时回退 `end_time`。`is_closed`、是否开始、是否允许提交等以服务器字段和最终提交响应为准，不擅自推断补交权限。

分页严格检查缺失字段、重复页和数量不一致，避免把错误响应误报为“没有作业”。

`assignments list` 未指定课程 ID 时，先获取 `my-courses`，默认仅保留 LMS 当前学期中已经开始且未结束的课程；`--all` 跳过学期和进行状态筛选。按课程 ID 去重，再以最多 4 个并发课程请求逐门翻页。结果按原课程顺序扁平化为数组，并加入 `course_id`/`course_name`。任何一门课失败都会使完整查询失败并带上课程信息，不静默漏掉课程。默认在单门或汇总后按 `submitted != true` 筛选，只列未完成（未提交）的作业；`--include-submitted` 取消筛选，`--pending` 等同默认。

## 上传（改变服务器数据）

前端 `updateServerData` 使用：

```json
{
  "name": "answer.pdf",
  "size": 1234,
  "parent_type": null,
  "parent_id": 0,
  "is_scorm": false,
  "is_wmpkg": false,
  "source": "",
  "is_marked_attachment": false,
  "embed_material_type": ""
}
```

1. `POST /api/uploads` 分配 `id` 和 `upload_url`。
2. `storage_type=S3` 且 `transcoder=WRPC`：PUT 原始文件字节，设置正确的 Content-Type/Content-Length；然后 `POST /internal-api/upload/callback/{id}`，载荷 `{"file_key": id}`。
3. 本地存储：对 `upload_url` PUT multipart，文件字段为 `file`。
4. GET `/api/uploads/{id}` 核对 ID/状态；仍在上传则短暂轮询，不能把失败状态报成成功。

其他专用存储（QINIU/CC）会明确拒绝。由于存储类型在分配 ID 后才能知道，失败可能留下资源库条目；错误会包含该 ID，不自动删除。

## 正式提交（改变服务器数据）

`POST /api/course/activities/{activity_id}/submissions`：

```json
{
  "comment": "<p>我的作业</p>",
  "uploads": [111, 222],
  "slides": [],
  "is_draft": false,
  "mode": "normal",
  "other_resources": [],
  "uploads_in_rich_text": []
}
```

与前端普通新版本提交保持一致。不走草稿 `PUT`，不模拟在线测验，不附带伪造的学习行为统计。CLI 不解析/上传 HTML 中的内嵌图片，`uploads_in_rich_text` 固定为空；图片请作为附件上传。

上传前验证所有本地文件，正式写入前默认输入作业 ID 二次确认；`--dry-run` 在任何上传/提交前返回。必须取得 `submission.id` 回执才能显示提交成功。所有写请求不自动重试。

## 录像：LMS → RMS v5

1. 筛选课程活动 `type=lesson`（`lecture_live` 是直播，不是回放活动）。
2. `GET /api/lessons/{lesson_id}/player-url?from_page=course`。
3. 从返回的 RMS 播放 URL 中提取 `lesson-activity/{code}/detail` 和 `token`。
4. `GET https://rms-v5.xjtu.edu.cn/api/v1/auth/embed-token?token=...`，取得 `data` 中的 JWT。
5. 带 `Authorization: Bearer ...` GET `/api/embed/lesson-activities/captures/{code}?lesson_activity_id={lesson_id}`。
6. 兼容顶层或 `data` 中的 `lesson_videos[]` / `videos[]`，使用 `download_url`；不把 JWT 发送到对象存储。
7. `INSTRUCTOR` 为老师/教室画面，`ENCODER` 为电脑/PPT 画面。保留 `mute`、`is_best_audio` 供用户判断音轨。

下载地址按需获取，不持久缓存临时令牌。RMS 业务错误或没有视频时明确报错，不当成下载成功。

## 下载与测试设计

下载 GET 使用流式读取和 read-idle timeout，无大文件总时长限制。同目录临时文件完成后才原子替换；默认 `persist_noclobber` 防止覆盖竞态。拒绝 HTML 登录页、冒充文件的 JSON 响应、空文件和长度不一致。

自动化测试仅使用人工构造的响应和本机 `wiremock`/TCP 服务，不依赖账号或校园网络。真实站点只读联调与 64 KiB MP4 探测属于开发期手动验证，不会被 `cargo test` 自动执行。真实上传和正式提交未执行，不能声称已端到端验证。

## REPL

REPL 仅把短命令转换为现有 CLI 参数，再走同一套认证、查询、下载和确认逻辑；没有额外的上传/提交捷径。`hw` 等价于 `assignments list`，`send` 等价于 `assignments submit`。`shell-words` 只负责引号/参数切分，不执行 shell；`rustyline` 只启用内存历史，不加载或写入历史文件。

每条命令从选定会话文件读取会话，结束后沿用原有 Cookie 刷新保存逻辑。登录、退出登录后，下条命令即可使用最新状态。命令出错返回提示符；管道模式在处理完后以非零退出码报告期间发生过的错误。自动化测试还启动真实 CLI 子进程验证短命令帮助、EOF、失败后继续、退出停止后续输入以及拒绝 stdin 密码登录。

REPL 中 `assignments show`、`assignments history` 在标准输出为终端（或设置了 `CLICOLOR_FORCE`）时输出带标签的文本而不是 JSON：`show` 依次为标题与活动 ID、状态行（已提交/未提交、提交次数、可否撤回）、开始与截止时间（按紧迫度着色）、题目说明（按可用宽度折行：中文等宽字符逐字断行，英文在空格处断行，长于整行的单词按字符拆开；每行不截断）、题目附件、个人最新提交（说明、附件、评分、教师评语）以及一行暗色提示 `完整数据：show <作业ID> --json`；`history` 为对齐表格（提交 ID、提交时间、版本、得分、附件数、说明、教师评语；只有存在评语时才有该列），最新的一次在前。管道、重定向和 `--json` 下的输出保持原来的 JSON 不变。

**操作码**：REPL 中 `courses`、`assignments list`、`materials list`、`recordings list`（含 `--json`）成功后，把结果里的 ID 按显示顺序记为课程、作业、课件、录像四张编号表（每次查询替换同类的整张表，空结果即清空）；对齐表格的最左列 `操作码` 就是行号 0、1、2…。解析完一条 REPL 命令后，如果它的 ID 参数小于 1000，就按类型查表替换成真实 ID：`assignments list` 的课程参数以及 `materials list`、`materials download`、`recordings list` 的课程参数查课程表；`assignments show/history/submit` 的活动参数查作业表；`materials download --id` 的参数查课件表；`recordings sources/download` 的参数查录像表（`--upload-id` 不在替换范围内）。查不到时命令不执行，返回说明来源与范围的错误，例如 `操作码 1 超出范围：最近一次 hw 共列出 1 项（0–0）`。发生替换时在 stderr 输出一行暗色的 `操作码 <行号> → <类型> ID <ID>`；每种类型在会话里第一次产生编号表后输出一条用法提示（窄终端里分成多行，不被终端折行）。一次性命令（非 REPL）不做替换。

REPL 的标准输出是终端（或设置了 `CLICOLOR_FORCE`）时，人类可读输出改为对齐表格并带 ANSI 高亮；列宽按显示宽度计算（中日韩字符占 2 列，`unicode-width`），表头加粗并随列着色，各列有固定底色（ID 列青色、课程名称蓝色、时间列品红色，正文不着色），未提交作业按紧迫度着色（已过截止时间红色、72 小时内到期黄色），已提交为绿色，单元格自身的高亮优先于列底色，同一门课只在首行显示课程。`NO_COLOR` 非空或 `TERM=dumb` 时不输出颜色。表格同时按终端宽度收窄：REPL 在每条命令前通过 `rustyline` 读取终端列数，总宽度（含列间两个空格，并留 1 列余量）不超过它；放不下时先在“弹性列”（课程名称、标题、文件名、录像标题）之间按自然宽度比例分配剩余宽度，仍放不下再从最宽的列起逐列压到至少 1 列，被截断的单元格（含表头）以 `…` 结尾，且不会把占 2 列的字符从中间切开，因此表格行不会在终端中折行。标准输出不是终端时，若设置了 `CLICOLOR_FORCE`，宽度取 `COLUMNS` 环境变量（≥10 的整数），否则不限宽。表格因此被截断时，表格下方输出一行暗色提示（`… 表示因终端宽度被截断的内容`）；REPL 的提示类文字（截断提示、“已隐藏 N 项已提交作业”）在窄终端里改为每段一行（放不下再截断），启动横幅在标题与键名列表放不下一行时把键名列表逐行排满（单个键名不拆开，因此终端窄于约 16 列时仍可能超出）。管道、重定向、`--json` 和一次性命令保持原有的制表符分隔纯文本，脚本不受影响；提示符的颜色通过 `rustyline` 的 `Highlighter::highlight_prompt` 加入，行编辑仍按未着色的提示符计算宽度。
