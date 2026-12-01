//! Synthetic fixtures only: these tests never contact XJTU or submit real work.
use serde_json::json;
use wiremock::{
  Mock, MockServer, ResponseTemplate,
  matchers::{body_bytes, body_json, header, method, path, query_param},
};
use xjtulms::{
  api::{LmsClient, recording_videos},
  submission::Submission,
};

fn client(server: &MockServer) -> LmsClient {
  LmsClient::for_test(format!("{}/", server.uri()).parse().unwrap(), 42).unwrap()
}

#[tokio::test]
async fn all_homework_pages_are_fetched() {
  let s = MockServer::start().await;
  for (page, items) in [(1, json!([{"id":1},{"id":2}])), (2, json!([{"id":3}]))] {
    Mock::given(method("GET"))
      .and(path("/api/courses/7/homework-activities"))
      .and(query_param("page", page.to_string()))
      .and(query_param("page_size", "50"))
      .respond_with(
        ResponseTemplate::new(200)
          .set_body_json(json!({"homework_activities":items,"pages":2,"total":3})),
      )
      .expect(1)
      .mount(&s)
      .await;
  }
  let items = client(&s).assignments(7).await.unwrap();
  assert_eq!(items.len(), 3);
  assert_eq!(items[2]["id"], 3);
}

#[tokio::test]
async fn repeated_pages_and_inconsistent_totals_are_errors() {
  let s = MockServer::start().await;
  Mock::given(method("GET"))
    .respond_with(ResponseTemplate::new(200).set_body_json(json!({
        "homework_activities":[{"id":1}],"pages":4,"total":4
    })))
    .expect(2)
    .mount(&s)
    .await;
  assert!(
    client(&s)
      .assignments(7)
      .await
      .unwrap_err()
      .to_string()
      .contains("重复")
  );
  s.reset().await;
  Mock::given(method("GET"))
    .respond_with(ResponseTemplate::new(200).set_body_json(json!({
        "homework_activities":[{"id":1}],"pages":1,"total":4
    })))
    .expect(1)
    .mount(&s)
    .await;
  assert!(
    client(&s)
      .assignments(7)
      .await
      .unwrap_err()
      .to_string()
      .contains("不一致")
  );
}

#[tokio::test]
async fn homework_detail_uses_real_deadline_from_list() {
  let s = MockServer::start().await;
  Mock::given(path("/api/activities/9"))
    .respond_with(ResponseTemplate::new(200).set_body_json(json!({
        "id":9,"course_id":7,"type":"homework","end_time":"2026-10-20T00:00:00Z"
    })))
    .mount(&s)
    .await;
  Mock::given(path("/api/courses/7/homework-activities")).respond_with(ResponseTemplate::new(200).set_body_json(json!({
        "homework_activities":[{"id":9,"deadline":"2026-10-01T00:00:00Z","submitted":true}],"total":1
    }))).mount(&s).await;
  let a = client(&s).assignment(9).await.unwrap();
  assert_eq!(xjtulms::model::deadline(&a), "2026-10-01T00:00:00Z");
  assert_eq!(a["end_time"], "2026-10-20T00:00:00Z");
}

#[tokio::test]
async fn group_homework_is_identified_before_reading_my_submission() {
  let s = MockServer::start().await;
  Mock::given(path("/api/activities/9"))
    .respond_with(ResponseTemplate::new(200).set_body_json(json!({
      "id":9,"course_id":7,"type":"homework","submit_by_group":true
    })))
    .mount(&s)
    .await;
  let err = client(&s).assignment_with_submission(9).await.unwrap_err();
  assert!(err.to_string().contains("小组作业"));
  assert_eq!(s.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn expired_login_html_and_malformed_lists_are_not_empty_success() {
  let s = MockServer::start().await;
  for response in [
    ResponseTemplate::new(200)
      .set_body_string("<html>login</html>")
      .insert_header("Content-Type", "text/html"),
    ResponseTemplate::new(403).set_body_json(json!({"message":"forbidden"})),
    ResponseTemplate::new(200).set_body_json(json!({"unexpected":[]})),
  ] {
    s.reset().await;
    Mock::given(method("GET"))
      .respond_with(response)
      .mount(&s)
      .await;
    assert!(client(&s).courses().await.is_err());
  }
}

#[tokio::test]
async fn missing_submission_is_null_not_a_failed_assignment() {
  let s = MockServer::start().await;
  Mock::given(path("/api/course/activities/9/students/42/submission"))
    .respond_with(ResponseTemplate::new(404))
    .expect(1)
    .mount(&s)
    .await;
  assert!(client(&s).my_submission(9).await.unwrap().is_null());
}

#[tokio::test]
async fn normal_submission_matches_frontend_payload_and_requires_receipt() {
  let s = MockServer::start().await;
  let payload = Submission::new("<p>answer</p>".into(), vec![10, 10]);
  Mock::given(method("POST"))
    .and(path("/api/course/activities/9/submissions"))
    .and(body_json(
      json!({"comment":"<p>answer</p>","uploads":[10],"slides":[],"is_draft":false,
            "mode":"normal","other_resources":[],"uploads_in_rich_text":[]}),
    ))
    .respond_with(ResponseTemplate::new(200).set_body_json(json!({"submission":{"id":100}})))
    .expect(1)
    .mount(&s)
    .await;
  assert_eq!(
    client(&s).submit(9, &payload).await.unwrap()["submission"]["id"],
    100
  );
  s.reset().await;
  Mock::given(method("POST"))
    .respond_with(ResponseTemplate::new(200).set_body_json(json!({"errors":{}})))
    .expect(1)
    .mount(&s)
    .await;
  assert!(client(&s).submit(9, &payload).await.is_err());
}

#[tokio::test]
async fn failed_submission_is_never_automatically_retried() {
  let s = MockServer::start().await;
  Mock::given(method("POST"))
    .respond_with(ResponseTemplate::new(500))
    .expect(1)
    .mount(&s)
    .await;
  assert!(
    client(&s)
      .submit(1, &Submission::new("answer".into(), vec![]))
      .await
      .is_err()
  );
}

#[tokio::test]
async fn empty_submission_sends_no_http_request() {
  let s = MockServer::start().await;
  assert!(
    client(&s)
      .submit(1, &Submission::new(String::new(), vec![]))
      .await
      .is_err()
  );
  assert!(s.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn s3_upload_puts_raw_bytes_then_notifies_callback() {
  let s = MockServer::start().await;
  let d = tempfile::tempdir().unwrap();
  let file = d.path().join("answer.txt");
  std::fs::write(&file, b"my answer").unwrap();
  Mock::given(method("POST")).and(path("/api/uploads"))
        .and(body_json(json!({"name":"answer.txt","size":9,"parent_type":null,"parent_id":0,
            "is_scorm":false,"is_wmpkg":false,"source":"","is_marked_attachment":false,"embed_material_type":""})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":11,"storage_type":"S3","transcoder":"WRPC","upload_url":format!("{}/object",s.uri())})))
        .expect(1).mount(&s).await;
  Mock::given(method("PUT"))
    .and(path("/object"))
    .and(header("Content-Type", "text/plain"))
    .and(body_bytes(b"my answer".to_vec()))
    .respond_with(ResponseTemplate::new(200))
    .expect(1)
    .mount(&s)
    .await;
  Mock::given(method("POST"))
    .and(path("/internal-api/upload/callback/11"))
    .and(body_json(json!({"file_key":11})))
    .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
    .expect(1)
    .mount(&s)
    .await;
  Mock::given(method("GET"))
    .and(path("/api/uploads/11"))
    .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":11,"status":"ready"})))
    .expect(1)
    .mount(&s)
    .await;
  assert_eq!(client(&s).upload(&file).await.unwrap()["id"], 11);
  let requests = s.received_requests().await.unwrap();
  assert_eq!(
    requests.iter().map(|r| r.url.path()).collect::<Vec<_>>(),
    vec![
      "/api/uploads",
      "/object",
      "/internal-api/upload/callback/11",
      "/api/uploads/11"
    ]
  );
}

#[tokio::test]
async fn local_upload_uses_multipart_and_no_s3_callback() {
  let s = MockServer::start().await;
  let d = tempfile::tempdir().unwrap();
  let file = d.path().join("answer.txt");
  std::fs::write(&file, b"local contents").unwrap();
  Mock::given(method("POST"))
    .and(path("/api/uploads"))
    .respond_with(
      ResponseTemplate::new(200)
        .set_body_json(json!({"id":12,"storage_type":"LOCAL","upload_url":"/local-upload"})),
    )
    .expect(1)
    .mount(&s)
    .await;
  Mock::given(method("PUT"))
    .and(path("/local-upload"))
    .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":12})))
    .expect(1)
    .mount(&s)
    .await;
  Mock::given(method("GET"))
    .and(path("/api/uploads/12"))
    .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":12,"status":"ready"})))
    .expect(1)
    .mount(&s)
    .await;
  assert!(client(&s).upload(&file).await.is_ok());
  let requests = s.received_requests().await.unwrap();
  assert_eq!(requests.len(), 3);
  let put = &requests[1];
  assert!(
    put.headers["content-type"]
      .to_str()
      .unwrap()
      .starts_with("multipart/form-data; boundary=")
  );
  let body = String::from_utf8_lossy(&put.body);
  assert!(body.contains("name=\"file\""));
  assert!(body.contains("filename=\"answer.txt\""));
  assert!(body.contains("local contents"));
}

#[tokio::test]
async fn upload_error_does_not_callback_or_retry_or_leak_signed_url() {
  let s = MockServer::start().await;
  let d = tempfile::tempdir().unwrap();
  let file = d.path().join("answer.txt");
  std::fs::write(&file, b"example").unwrap();
  Mock::given(method("POST")).and(path("/api/uploads"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id":13,"storage_type":"S3","transcoder":"WRPC","upload_url":format!("{}/object?secret=not-for-logs",s.uri())})))
        .expect(1).mount(&s).await;
  Mock::given(method("PUT"))
    .and(path("/object"))
    .respond_with(ResponseTemplate::new(500))
    .expect(1)
    .mount(&s)
    .await;
  let error = format!("{:#}", client(&s).upload(&file).await.unwrap_err());
  assert!(error.contains("13"));
  assert!(!error.contains("not-for-logs"));
  assert_eq!(s.received_requests().await.unwrap().len(), 2);
}

#[test]
fn rms_compatibility_and_errors() {
  for v in [
    json!({"data":{"videos":[{"id":1}]}}),
    json!({"data":{"lesson_videos":[{"id":1}]}}),
    json!({"lesson_videos":[{"id":1}]}),
  ] {
    assert_eq!(recording_videos(&v).unwrap()[0]["id"], 1);
  }
  assert!(recording_videos(&json!({"error":{"code":403},"data":{"videos":[]}})).is_err());
  assert!(recording_videos(&json!({"data":{"videos":[]}})).is_err());
}

#[tokio::test]
async fn api_paths_cannot_replace_origin() {
  let s = MockServer::start().await;
  let c = client(&s);
  assert!(c.get("//evil.example/path").await.is_err());
  assert!(c.get("https://evil.example/path").await.is_err());
  assert!(s.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn all_courses_are_merged_with_labels_pagination_and_stable_order() {
  let s = MockServer::start().await;
  Mock::given(method("GET"))
    .and(path("/api/my-courses"))
    .respond_with(ResponseTemplate::new(200).set_body_json(json!({"courses":[
      {"id":7,"name":"课程甲"},{"id":8,"name":"无作业"},
      {"id":9,"display_name":"历史课程","is_closed":true},{"id":7,"name":"重复记录"}
    ]})))
    .expect(1)
    .mount(&s)
    .await;
  for (page, items) in [
    (1, json!([{"id":71,"submitted":true}])),
    (2, json!([{"id":72,"submitted":false}])),
  ] {
    Mock::given(method("GET"))
      .and(path("/api/courses/7/homework-activities"))
      .and(query_param("page", page.to_string()))
      .respond_with(
        ResponseTemplate::new(200)
          .set_body_json(json!({"homework_activities":items,"pages":2,"total":2})),
      )
      .expect(1)
      .mount(&s)
      .await;
  }
  Mock::given(method("GET"))
    .and(path("/api/courses/8/homework-activities"))
    .respond_with(
      ResponseTemplate::new(200).set_body_json(json!({"homework_activities":[],"total":0})),
    )
    .expect(1)
    .mount(&s)
    .await;
  Mock::given(method("GET"))
    .and(path("/api/courses/9/homework-activities"))
    .respond_with(
      ResponseTemplate::new(200)
        .set_body_json(json!({"homework_activities":[{"id":91,"title":"旧作业"}],"total":1})),
    )
    .expect(1)
    .mount(&s)
    .await;
  let result = client(&s).scoped_assignments(true).await.unwrap();
  assert_eq!(
    result,
    vec![
      json!({"id":71,"submitted":true,"course_id":7,"course_name":"课程甲"}),
      json!({"id":72,"submitted":false,"course_id":7,"course_name":"课程甲"}),
      json!({"id":91,"title":"旧作业","course_id":9,"course_name":"历史课程"}),
    ]
  );
}

#[tokio::test]
async fn no_courses_is_an_empty_assignment_list() {
  let s = MockServer::start().await;
  Mock::given(method("GET"))
    .and(path("/api/my-courses"))
    .respond_with(ResponseTemplate::new(200).set_body_json(json!({"courses":[]})))
    .expect(1)
    .mount(&s)
    .await;
  assert!(
    client(&s)
      .scoped_assignments(true)
      .await
      .unwrap()
      .is_empty()
  );
  assert_eq!(s.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn all_course_failure_reports_course_instead_of_silently_omitting_it() {
  let s = MockServer::start().await;
  Mock::given(method("GET"))
    .and(path("/api/my-courses"))
    .respond_with(
      ResponseTemplate::new(200)
        .set_body_json(json!({"courses":[{"id":7,"name":"甲"},{"id":8,"name":"乙"}]})),
    )
    .mount(&s)
    .await;
  Mock::given(path("/api/courses/7/homework-activities"))
    .respond_with(
      ResponseTemplate::new(200)
        .set_body_json(json!({"homework_activities":[{"id":71}],"total":1})),
    )
    .mount(&s)
    .await;
  Mock::given(path("/api/courses/8/homework-activities"))
    .respond_with(ResponseTemplate::new(403))
    .mount(&s)
    .await;
  let error = format!(
    "{:#}",
    client(&s).scoped_assignments(true).await.unwrap_err()
  );
  assert!(error.contains("课程 8（乙）"));
  assert!(error.contains("不完整"));
  assert!(error.contains("403"));
}

#[tokio::test]
async fn invalid_course_id_is_not_ignored() {
  let s = MockServer::start().await;
  Mock::given(path("/api/my-courses"))
    .respond_with(ResponseTemplate::new(200).set_body_json(json!({"courses":[{"name":"缺少 ID"}]})))
    .expect(1)
    .mount(&s)
    .await;
  assert!(client(&s).scoped_assignments(true).await.is_err());
  assert_eq!(s.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn default_scope_matches_active_semester_and_course_window_before_fetching_homework() {
  let s = MockServer::start().await;
  Mock::given(path("/api/semesters"))
    .respond_with(
      ResponseTemplate::new(200).set_body_json(json!({"semesters":[
        {"id":9,"is_active":false},{"id":2,"is_active":true}
      ]})),
    )
    .expect(1)
    .mount(&s)
    .await;
  let courses = json!([
    {"id":11,"name":"旧课仍开放","semester":{"id":9},"end_date":null},
    {"id":12,"name":"本学期","semester":{"id":2},"start_date":"2000-01-01","end_date":null},
    {"id":13,"semester_id":2,"is_closed":true},
    {"id":14,"semester_id":2,"start_date":"2999-01-01"},
    {"id":15,"semester_id":2,"end_date":"2000-01-01"},
    {"id":16,"semester":null}
  ]);
  Mock::given(path("/api/my-courses"))
    .respond_with(ResponseTemplate::new(200).set_body_json(json!({"courses":courses})))
    .expect(2)
    .mount(&s)
    .await;
  Mock::given(path("/api/courses/12/homework-activities"))
    .respond_with(
      ResponseTemplate::new(200)
        .set_body_json(json!({"homework_activities":[{"id":120}],"total":1})),
    )
    .expect(1)
    .mount(&s)
    .await;
  let c = client(&s);
  let result = c.scoped_assignments(false).await.unwrap();
  assert_eq!(
    result,
    vec![json!({"id":120,"course_id":12,"course_name":"本学期"})]
  );
  assert_eq!(c.selected_courses(true).await.unwrap().len(), 6);
}

#[tokio::test]
async fn missing_active_semester_does_not_fall_back_to_history() {
  let s = MockServer::start().await;
  Mock::given(path("/api/semesters"))
    .respond_with(
      ResponseTemplate::new(200).set_body_json(json!({"semesters":[{"id":9,"is_active":false}]})),
    )
    .mount(&s)
    .await;
  Mock::given(path("/api/my-courses"))
    .respond_with(
      ResponseTemplate::new(200).set_body_json(json!({"courses":[{"id":1,"semester_id":9}]})),
    )
    .mount(&s)
    .await;
  assert!(
    client(&s)
      .selected_courses(false)
      .await
      .unwrap_err()
      .to_string()
      .contains("--all")
  );
}

#[test]
fn course_window_includes_start_and_end_days_and_uses_semester_code_when_name_missing() {
  use xjtulms::model::{course_running, semester_label};
  let course = json!({"start_date":"2026-09-01","end_date":"2026-09-21","academic_year":{"name":"2026-2027"},"semester":{"code":"2026-1","name":null}});
  for (date, expected) in [
    ("2026-08-31", false),
    ("2026-09-01", true),
    ("2026-09-21", true),
    ("2026-09-22", false),
  ] {
    assert_eq!(
      course_running(&course, date.parse().unwrap()).unwrap(),
      expected
    );
  }
  assert_eq!(semester_label(&course), "2026-2027 · 2026-1");
}

#[tokio::test]
async fn quiz_query_reads_all_exam_list_pages_without_starting_an_attempt() {
  let s = MockServer::start().await;
  for (page, id) in [(1, 123), (2, 456)] {
    Mock::given(method("GET"))
      .and(path("/api/courses/7/exam-list"))
      .and(query_param("page", page.to_string()))
      .and(query_param("page_size", "50"))
      .respond_with(
        ResponseTemplate::new(200)
          .set_body_json(json!({"exams":[{"id":id,"title":"课堂测验"}],"pages":2,"total":2})),
      )
      .expect(1)
      .mount(&s)
      .await;
  }
  let rows = client(&s).quizzes(7).await.unwrap();
  assert_eq!(rows.len(), 2);
  assert_eq!(rows[1]["id"], 456);
  assert_eq!(s.received_requests().await.unwrap().len(), 2);
}
