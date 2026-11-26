use std::{
  io::{Read, Write},
  net::TcpListener,
};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
use xjtulms::{api::LmsClient, download::download};

#[tokio::test]
async fn streams_binary_and_requires_explicit_overwrite() {
  let s = MockServer::start().await;
  let c = LmsClient::for_test(s.uri().parse().unwrap(), 1).unwrap();
  let data = vec![0x93; 256 * 1024];
  Mock::given(method("GET"))
    .respond_with(
      ResponseTemplate::new(200)
        .set_body_bytes(data.clone())
        .insert_header("Content-Type", "application/octet-stream"),
    )
    .expect(2)
    .mount(&s)
    .await;
  let d = tempfile::tempdir().unwrap();
  let target = d.path().join("课件.pdf");
  let url = s.uri().parse().unwrap();
  let result = download(&c.http, url, &target, false, true).await.unwrap();
  assert_eq!(result.bytes, data.len() as u64);
  assert_eq!(std::fs::read(&target).unwrap(), data);
  assert!(
    download(&c.http, s.uri().parse().unwrap(), &target, false, true)
      .await
      .is_err()
  );
  assert!(
    download(&c.http, s.uri().parse().unwrap(), &target, true, true)
      .await
      .is_ok()
  );
  assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn html_and_http_errors_never_replace_existing_file() {
  let s = MockServer::start().await;
  let c = LmsClient::for_test(s.uri().parse().unwrap(), 1).unwrap();
  let d = tempfile::tempdir().unwrap();
  let target = d.path().join("video.mp4");
  std::fs::write(&target, b"original").unwrap();
  for r in [
    ResponseTemplate::new(200).set_body_raw("<html>login</html>", "text/html"),
    ResponseTemplate::new(200).set_body_json(serde_json::json!({"error":"not a video"})),
    ResponseTemplate::new(403),
    ResponseTemplate::new(200),
  ] {
    s.reset().await;
    Mock::given(method("GET")).respond_with(r).mount(&s).await;
    assert!(
      download(&c.http, s.uri().parse().unwrap(), &target, true, true)
        .await
        .is_err()
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"original");
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
  }
}

#[tokio::test]
async fn truncated_response_cleans_up_partial_file() {
  let listener = TcpListener::bind("127.0.0.1:0").unwrap();
  let addr = listener.local_addr().unwrap();
  let server = std::thread::spawn(move || {
    let (mut stream, _) = listener.accept().unwrap();
    let mut b = [0u8; 4096];
    let _ = stream.read(&mut b);
    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 100\r\nConnection: close\r\n\r\nabc").unwrap();
  });
  let base = format!("http://{addr}/").parse().unwrap();
  let c = LmsClient::for_test(base, 1).unwrap();
  let d = tempfile::tempdir().unwrap();
  let target = d.path().join("out.mp4");
  assert!(
    download(&c.http, c.base.clone(), &target, false, true)
      .await
      .is_err()
  );
  assert!(!target.exists());
  assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
  server.join().unwrap();
}
