use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, stream};
use reqwest::{Client, RequestBuilder, Response, cookie::Jar, header};
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path, sync::Arc, time::Duration};
use url::Url;

use crate::{
  session::{LMS, Session},
  submission::Submission,
};

pub const RMS: &str = "https://rms-v5.xjtu.edu.cn/";
pub const USER_AGENT: &str = concat!("Mozilla/5.0 xjtulms/", env!("CARGO_PKG_VERSION"));

pub struct LmsClient {
  pub http: Client,
  pub jar: Arc<Jar>,
  pub base: Url,
  pub user_id: u64,
}

pub fn http_client(jar: Arc<Jar>) -> Result<Client> {
  Ok(
    Client::builder()
      .cookie_provider(jar)
      .user_agent(USER_AGENT)
      .connect_timeout(Duration::from_secs(20))
      .read_timeout(Duration::from_secs(60))
      .redirect(reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 15 {
          return attempt.error("重定向过多");
        }
        if validate_url(attempt.url()).is_err() {
          return attempt.error("拒绝不安全的重定向");
        }
        // CAS may redirect POST requests. Never forward a credential-bearing
        // form outside the official authentication/LMS hosts.
        if attempt.previous().iter().any(|u| {
          matches!(
            u.host_str(),
            Some("login.xjtu.edu.cn" | "identity1.xjtu.edu.cn")
          )
        }) && !matches!(
          attempt.url().host_str(),
          Some("login.xjtu.edu.cn" | "identity1.xjtu.edu.cn" | "lms.xjtu.edu.cn")
        ) {
          return attempt.error("拒绝将认证请求重定向到非官方域名");
        }
        attempt.follow()
      }))
      .build()?,
  )
}

/// Production URLs must use TLS; HTTP loopback is permitted for offline mock tests.
pub fn validate_url(url: &Url) -> Result<()> {
  ensure!(
    url.username().is_empty() && url.password().is_none(),
    "URL 不能包含凭据"
  );
  let local = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
  ensure!(
    url.scheme() == "https" || (local && url.scheme() == "http"),
    "拒绝非 HTTPS 资源地址"
  );
  Ok(())
}

pub async fn send(request: RequestBuilder) -> Result<Response> {
  // Signed object-storage URLs and CAS tokens must not appear in error chains.
  request
    .send()
    .await
    .map_err(|e| e.without_url())
    .context("网络请求失败")
}

pub async fn json_response(response: Response) -> Result<Value> {
  let status = response.status();
  if matches!(status.as_u16(), 401 | 403) {
    bail!("HTTP {status}：会话过期或没有权限，请运行 xjtulms login 后重试");
  }
  ensure!(
    status.is_success(),
    "服务端返回 HTTP {status}（未自动重试；写操作请先核对网站记录）"
  );
  let content_type = response
    .headers()
    .get(header::CONTENT_TYPE)
    .and_then(|v| v.to_str().ok())
    .unwrap_or("");
  ensure!(
    content_type.contains("json"),
    "服务器未返回 JSON，可能会话已过期、跳到了登录页面或接口发生变化；请重新登录"
  );
  response
    .json()
    .await
    .map_err(|e| e.without_url())
    .context("解析服务器 JSON 失败")
}

impl LmsClient {
  pub fn new(session: Option<&Session>) -> Result<Self> {
    let base = Url::parse(LMS)?;
    let jar = Arc::new(Jar::default());
    if let Some(s) = session {
      s.restore(&jar, &base)?;
    }
    Ok(Self {
      http: http_client(jar.clone())?,
      jar,
      base,
      user_id: session.map_or(0, |s| s.user_id),
    })
  }

  /// A test constructor; the CLI does not accept an arbitrary credential destination.
  pub fn for_test(base: Url, user_id: u64) -> Result<Self> {
    validate_url(&base)?;
    let jar = Arc::new(Jar::default());
    Ok(Self {
      http: http_client(jar.clone())?,
      jar,
      base,
      user_id,
    })
  }

  pub fn request(&self, method: reqwest::Method, path: &str) -> Result<RequestBuilder> {
    ensure!(
      path.starts_with('/') && !path.starts_with("//"),
      "必须是站内 API 路径"
    );
    let url = self.base.join(path)?;
    ensure!(url.origin() == self.base.origin(), "API 必须在 LMS 站内");
    Ok(
      self
        .http
        .request(method, url)
        .header(header::ACCEPT, "application/json")
        .header(header::REFERER, self.base.as_str())
        .header("X-Requested-With", "XMLHttpRequest")
        .timeout(Duration::from_secs(45)),
    )
  }

  pub async fn get(&self, path: &str) -> Result<Value> {
    json_response(send(self.request(reqwest::Method::GET, path)?).await?).await
  }

  pub async fn profile(&self) -> Result<Value> {
    self.get("/api/profile").await
  }

  pub fn snapshot(&self) -> Result<Session> {
    Session::from_jar(&self.jar, &self.base, self.user_id)
  }

  pub async fn courses(&self) -> Result<Vec<Value>> {
    array(self.get("/api/my-courses").await?, "courses")
  }

  /// Scope by the school's active semester, never by the largest ID or newest enrollment.
  pub async fn selected_courses(&self, all: bool) -> Result<Vec<Value>> {
    if all {
      return self.courses().await;
    }
    let (courses, terms) = tokio::join!(self.courses(), self.get("/api/semesters"));
    let courses = courses?;
    if courses.is_empty() {
      return Ok(courses);
    }
    let terms = array(terms?, "semesters")?;
    let mut active = HashSet::new();
    for term in terms.iter().filter(|t| t["is_active"] == true) {
      active.insert(term["id"].as_u64().context("当前学期缺少 ID")?);
    }
    ensure!(
      !active.is_empty(),
      "LMS 没有标记当前学期；可用 --all 查看所有课程"
    );
    let today = chrono::Utc::now()
      .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
      .date_naive();
    let mut selected = Vec::new();
    for c in courses {
      if crate::model::semester_id(&c).is_some_and(|id| active.contains(&id))
        && crate::model::course_running(&c, today)?
      {
        selected.push(c);
      }
    }
    Ok(selected)
  }

  pub async fn activities(&self, course: u64) -> Result<Vec<Value>> {
    array(
      self
        .get(&format!("/api/courses/{course}/activities?sub_course_id=0"))
        .await?,
      "activities",
    )
  }

  pub async fn assignments(&self, course: u64) -> Result<Vec<Value>> {
    self
      .paginated(
        &format!("/api/courses/{course}/homework-activities"),
        "homework_activities",
      )
      .await
  }

  /// Student-visible exam metadata. Listing never opens a timed attempt.
  pub async fn quizzes(&self, course: u64) -> Result<Vec<Value>> {
    self
      .paginated(&format!("/api/courses/{course}/exam-list"), "exams")
      .await
  }

  pub async fn scoped_quizzes(&self, all: bool) -> Result<Vec<Value>> {
    self.scoped_course_items(all, true).await
  }

  /// Fetch assignments in the requested course scope, keeping server order and limiting concurrency.
  /// Fail explicitly rather than reporting a partial result as a complete list.
  pub async fn scoped_assignments(&self, all: bool) -> Result<Vec<Value>> {
    self.scoped_course_items(all, false).await
  }

  async fn scoped_course_items(&self, all: bool, quizzes: bool) -> Result<Vec<Value>> {
    let label = if quizzes { "测验" } else { "作业" };
    let mut courses = Vec::new();
    let mut seen = HashSet::new();
    for course in self.selected_courses(all).await? {
      let id = course["id"]
        .as_u64()
        .filter(|id| *id > 0)
        .context("课程列表条目缺少有效 ID")?;
      if !seen.insert(id) {
        continue;
      }
      let name = course["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| course["display_name"].as_str().filter(|s| !s.is_empty()))
        .map(str::to_owned)
        .unwrap_or_else(|| format!("课程 {id}"));
      courses.push((id, name));
    }
    let mut requests = stream::iter(courses.into_iter().enumerate().map(
      |(index, (id, name))| async move {
        let mut list = if quizzes {
          self.quizzes(id).await
        } else {
          self.assignments(id).await
        }
        .with_context(|| {
          format!(
            "读取课程 {id}（{}）{label}失败；未返回不完整的全课程列表",
            crate::model::terminal_text(&name)
          )
        })?;
        for activity in &mut list {
          let object = activity.as_object_mut().context("列表条目不是对象")?;
          object.insert("course_id".into(), json!(id));
          object.insert("course_name".into(), json!(name));
        }
        Ok::<_, anyhow::Error>((index, list))
      },
    ))
    .buffer_unordered(4);
    let mut batches = Vec::new();
    while let Some(batch) = requests.next().await {
      batches.push(batch?);
    }
    batches.sort_unstable_by_key(|(index, _)| *index);
    Ok(batches.into_iter().flat_map(|(_, items)| items).collect())
  }

  pub async fn paginated(&self, path: &str, key: &str) -> Result<Vec<Value>> {
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for page in 1..=1000u64 {
      let request = self
        .request(reqwest::Method::GET, path)?
        .query(&[("page", page), ("page_size", 50)]);
      let v = json_response(send(request).await?).await?;
      let items = v[key].as_array().context("分页接口缺少列表字段")?;
      if items.is_empty() {
        ensure!(
          v["total"]
            .as_u64()
            .is_none_or(|total| result.len() as u64 >= total),
          "分页响应提前结束，拒绝返回不完整列表"
        );
        return Ok(result);
      }
      let before = result.len();
      for item in items {
        let id = item["id"].as_u64().context("分页条目缺少 id")?;
        if seen.insert(id) {
          result.push(item.clone());
        }
      }
      ensure!(
        result.len() > before,
        "服务端重复返回同一页，停止分页以避免死循环"
      );
      if v["total"]
        .as_u64()
        .is_some_and(|total| result.len() as u64 >= total)
        || v["pages"].as_u64().is_some_and(|pages| page >= pages)
        || (v.get("pages").is_none() && v.get("total").is_none() && items.len() < 50)
      {
        ensure!(
          v["total"]
            .as_u64()
            .is_none_or(|total| result.len() as u64 >= total),
          "分页元数据不一致，拒绝返回不完整列表"
        );
        return Ok(result);
      }
    }
    bail!("分页超过安全上限，拒绝返回不完整列表")
  }

  /// File IDs and activity IDs are independent. Only a missing activity is a lookup miss.
  pub async fn optional_activity(&self, id: u64) -> Result<Option<Value>> {
    let path = format!("/api/activities/{id}");
    let response = send(self.request(reqwest::Method::GET, &path)?).await?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
      return Ok(None);
    }
    Ok(Some(json_response(response).await?))
  }

  pub async fn activity(&self, id: u64) -> Result<Value> {
    self.get(&format!("/api/activities/{id}")).await
  }

  /// The real due date can be present only in the list endpoint, not the detail.
  pub async fn assignment(&self, id: u64) -> Result<Value> {
    self
      .with_assignment_brief(id, self.activity(id).await?)
      .await
  }

  pub async fn assignment_with_submission(&self, id: u64) -> Result<(Value, Value)> {
    let detail = self.activity(id).await?;
    ensure!(detail["type"] == "homework", "该活动不是作业");
    ensure!(
      detail["submit_by_group"] != true,
      "小组作业请在网页端查看提交记录（当前 CLI 只读取个人提交）"
    );
    tokio::try_join!(
      self.with_assignment_brief(id, detail),
      self.my_submission(id)
    )
  }

  async fn with_assignment_brief(&self, id: u64, mut detail: Value) -> Result<Value> {
    ensure!(detail["type"] == "homework", "该活动不是作业");
    let course = detail["course_id"]
      .as_u64()
      .context("作业详情缺少 course_id")?;
    if let Some(brief) = self
      .assignments(course)
      .await?
      .iter()
      .find(|a| a["id"].as_u64() == Some(id))
    {
      for key in [
        "deadline",
        "submitted",
        "submitted_status",
        "can_make_up_homework",
      ] {
        if let Some(v) = brief.get(key) {
          detail[key] = v.clone();
        }
      }
    }
    Ok(detail)
  }

  pub async fn my_submission(&self, id: u64) -> Result<Value> {
    ensure!(self.user_id != 0, "缺少用户 ID，请重新登录");
    let path = format!(
      "/api/course/activities/{id}/students/{}/submission",
      self.user_id
    );
    let response = send(self.request(reqwest::Method::GET, &path)?).await?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
      return Ok(Value::Null);
    }
    json_response(response).await
  }

  pub async fn submission_history(&self, id: u64) -> Result<Value> {
    ensure!(self.user_id != 0, "缺少用户 ID，请重新登录");
    self
      .get(&format!(
        "/api/activities/{id}/students/{}/submission_list",
        self.user_id
      ))
      .await
  }

  pub async fn submit(&self, id: u64, payload: &Submission) -> Result<Value> {
    payload.validate()?;
    let value = json_response(
      send(
        self
          .request(
            reqwest::Method::POST,
            &format!("/api/course/activities/{id}/submissions"),
          )?
          .json(payload),
      )
      .await?,
    )
    .await?;
    ensure!(
      value["submission"]["id"].as_u64().is_some(),
      "服务器未返回提交回执 ID，不能确认成功；请先在网站核对，不要直接重试"
    );
    Ok(value)
  }

  pub async fn file_url(&self, id: u64) -> Result<Url> {
    let v = self.get(&format!("/api/uploads/{id}/url")).await?;
    let url = self.base.join(
      v["url"]
        .as_str()
        .context("接口没有提供下载地址（可能无下载权限）")?,
    )?;
    validate_url(&url)?;
    Ok(url)
  }

  pub async fn upload(&self, path: &Path) -> Result<Value> {
    let meta = tokio::fs::metadata(path)
      .await
      .context("无法读取上传文件")?;
    ensure!(
      meta.is_file() && meta.len() > 0,
      "上传目标必须是非空普通文件"
    );
    tokio::fs::File::open(path)
      .await
      .context("上传文件没有读取权限")?;
    let name = path
      .file_name()
      .and_then(|n| n.to_str())
      .context("文件名必须是 UTF-8")?;
    let payload = json!({"name":name,"size":meta.len(),"parent_type":null,"parent_id":0,
            "is_scorm":false,"is_wmpkg":false,"source":"","is_marked_attachment":false,"embed_material_type":""});
    let allocated = json_response(
      send(
        self
          .request(reqwest::Method::POST, "/api/uploads")?
          .json(&payload),
      )
      .await?,
    )
    .await?;
    let id = allocated["id"].as_u64().context("上传初始化未返回 ID")?;
    self
      .upload_allocated(path, &allocated)
      .await
      .with_context(|| {
        format!("上传 {id} 未完成；未自动重试或删除服务器文件，请在个人资源库核对")
      })?;
    let mut info = self.get(&format!("/api/uploads/{id}")).await?;
    // The blob may be waiting for transcoding; that is distinct from still uploading.
    for _ in 0..5 {
      if info["status"] != "uploading" {
        break;
      }
      tokio::time::sleep(Duration::from_secs(1)).await;
      info = self.get(&format!("/api/uploads/{id}")).await?;
    }
    ensure!(
      info["status"].as_str().is_some(),
      "上传 {id} 的响应缺少状态，不能确认完成"
    );
    ensure!(
      info["status"] != "uploading" && info["status"] != "error" && info["status"] != "failed",
      "文件 {id} 的服务端状态尚未完成或失败，请在网站核对"
    );
    ensure!(info["id"].as_u64() == Some(id), "上传结果 ID 不匹配");
    Ok(info)
  }

  async fn upload_allocated(&self, path: &Path, allocated: &Value) -> Result<()> {
    let id = allocated["id"].as_u64().context("缺少上传 ID")?;
    let url = self.base.join(
      allocated["upload_url"]
        .as_str()
        .context("缺少 upload_url")?,
    )?;
    validate_url(&url)?;
    let storage = allocated["storage_type"].as_str().context("缺少存储类型")?;
    ensure!(
      storage != "QINIU" && !allocated["is_cc_video"].as_bool().unwrap_or(false),
      "暂不支持 QINIU/CC 存储上传；交大当前的本地与 S3/WRPC 存储受支持"
    );
    let raw = storage == "S3" && allocated["transcoder"] == "WRPC";
    let mut request = self.http.put(url);
    if raw {
      let f = tokio::fs::File::open(path).await?;
      let len = f.metadata().await?.len();
      request = request
        .header(
          header::CONTENT_TYPE,
          mime_guess::from_path(path).first_or_octet_stream().as_ref(),
        )
        .header(header::CONTENT_LENGTH, len)
        .body(f);
    } else {
      let form = reqwest::multipart::Form::new().file("file", path).await?;
      request = request.multipart(form);
    }
    let response = send(request).await?;
    ensure!(
      response.status().is_success(),
      "文件传输失败：HTTP {}",
      response.status()
    );
    // A 200 CAS HTML page must never be considered a successful upload.
    ensure!(
      !response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .contains("text/html"),
      "上传返回登录页，请重新登录"
    );
    if raw {
      let response = send(
        self
          .request(
            reqwest::Method::POST,
            &format!("/internal-api/upload/callback/{id}"),
          )?
          .json(&json!({"file_key":id})),
      )
      .await?;
      ensure!(
        response.status().is_success(),
        "上传回调失败：HTTP {}",
        response.status()
      );
    }
    Ok(())
  }

  pub async fn recording_sources(&self, lesson: u64) -> Result<Vec<Value>> {
    let v = self
      .get(&format!(
        "/api/lessons/{lesson}/player-url?from_page=course"
      ))
      .await?;
    let player = Url::parse(v["url"].as_str().context("缺少录像播放地址")?)?;
    ensure!(
      player.scheme() == "https" && player.host_str() == Some("rms-v5.xjtu.edu.cn"),
      "不支持的录像平台，当前仅支持交大 RMS v5"
    );
    let parts: Vec<_> = player.path_segments().context("录像路径错误")?.collect();
    let pos = parts
      .iter()
      .position(|p| *p == "lesson-activity")
      .context("录像地址缺少 lesson-activity")?;
    let code = parts.get(pos + 1).context("录像地址缺少 code")?;
    ensure!(
      code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'),
      "录像 code 非法"
    );
    let token = player
      .query_pairs()
      .find(|(k, _)| k == "token")
      .context("录像播放地址缺少 token")?
      .1
      .into_owned();
    let auth = json_response(
      send(
        self
          .http
          .get(format!("{RMS}api/v1/auth/embed-token"))
          .query(&[("token", token)])
          .timeout(Duration::from_secs(45)),
      )
      .await?,
    )
    .await?;
    let jwt = auth["data"].as_str().context("RMS 未返回访问令牌")?;
    let capture = json_response(
      send(
        self
          .http
          .get(format!("{RMS}api/embed/lesson-activities/captures/{code}"))
          .query(&[("lesson_activity_id", lesson)])
          .bearer_auth(jwt)
          .timeout(Duration::from_secs(45)),
      )
      .await?,
    )
    .await?;
    recording_videos(&capture)
  }
}

fn array(v: Value, key: &str) -> Result<Vec<Value>> {
  v[key]
    .as_array()
    .cloned()
    .with_context(|| format!("接口响应缺少 {key} 数组"))
}

/// RMS deployments expose either videos or lesson_videos, nested or at the root.
pub fn recording_videos(capture: &Value) -> Result<Vec<Value>> {
  if let Some(code) = capture["error"]["code"].as_i64() {
    ensure!(
      code == 0,
      "RMS 业务接口返回错误代码 {code}，没有获得录像权限"
    );
  }
  for container in [&capture["data"], capture] {
    for key in ["lesson_videos", "videos"] {
      if let Some(v) = container[key].as_array().filter(|v| !v.is_empty()) {
        return Ok(v.clone());
      }
    }
  }
  bail!("暂无可用录像，可能未结束录制、尚未转码或缺少访问权限")
}
