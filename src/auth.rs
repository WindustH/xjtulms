use crate::api::{LmsClient, json_response, send};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use rsa::{Pkcs1v15Encrypt, RsaPublicKey, pkcs8::DecodePublicKey};
use scraper::{Html, Selector};
use std::{collections::BTreeMap, time::Duration};
use url::Url;
use zeroize::Zeroizing;

pub fn login_fields(html: &str) -> Result<BTreeMap<String, String>> {
  let doc = Html::parse_document(html);
  let form_sel = Selector::parse("form#fm1").unwrap();
  let form = doc
    .select(&form_sel)
    .next()
    .context("未找到 CAS 密码登录表单；页面可能更新，请使用 login --cookie-file")?;
  let input_sel = Selector::parse("input[name]").unwrap();
  let mut fields = BTreeMap::new();
  for input in form.select(&input_sel) {
    if matches!(
      input.value().attr("type"),
      Some("checkbox" | "submit" | "button")
    ) {
      continue;
    }
    fields.insert(
      input.value().attr("name").unwrap().to_owned(),
      input.value().attr("value").unwrap_or("").to_owned(),
    );
  }
  ensure!(
    fields.get("execution").is_some_and(|x| !x.is_empty()),
    "CAS 表单缺少 execution"
  );
  ensure!(
    fields.get("_eventId").is_some_and(|x| x == "submit"),
    "CAS 不是密码登录表单"
  );
  Ok(fields)
}

pub fn check_cas(url: &Url) -> Result<()> {
  ensure!(
    url.scheme() == "https"
      && url.host_str() == Some("login.xjtu.edu.cn")
      && url.path() == "/cas/login"
      && url.username().is_empty()
      && url.password().is_none(),
    "身份认证跳转不是交大 CAS 登录页，拒绝发送密码；请使用浏览器登录后导入 Cookie"
  );
  Ok(())
}

/// CAS emits an unwrapped base64 line, which strict PEM decoders reject.
pub fn parse_public_key(pem: &str) -> Result<RsaPublicKey> {
  let body = pem
    .trim()
    .strip_prefix("-----BEGIN PUBLIC KEY-----")
    .and_then(|s| s.trim().strip_suffix("-----END PUBLIC KEY-----"))
    .context("CAS 公钥不是 SubjectPublicKeyInfo PEM")?;
  let compact: String = body.chars().filter(|c| !c.is_whitespace()).collect();
  let der = STANDARD.decode(compact).context("CAS 公钥 Base64 错误")?;
  RsaPublicKey::from_public_key_der(&der).context("CAS RSA 公钥解析失败")
}

pub async fn login(client: &mut LmsClient, username: &str, password: &str) -> Result<()> {
  ensure!(
    !username.trim().is_empty() && !password.is_empty(),
    "账号密码不能为空"
  );
  let r = send(
    client
      .http
      .get(client.base.join("login")?)
      .timeout(Duration::from_secs(45)),
  )
  .await?;
  let cas = r.url().clone();
  check_cas(&cas)?;
  let html = r.text().await.map_err(|e| e.without_url())?;
  let mut fields = login_fields(&html)?;
  let r = send(
    client
      .http
      .get("https://login.xjtu.edu.cn/cas/jwt/publicKey")
      .timeout(Duration::from_secs(30)),
  )
  .await?;
  ensure!(r.status().is_success(), "CAS 公钥获取失败");
  let pem = r.text().await.map_err(|e| e.without_url())?;
  let key = parse_public_key(&pem)?;
  let encrypted = Zeroizing::new(format!(
    "__RSA__{}",
    STANDARD.encode(key.encrypt(&mut rand::rngs::OsRng, Pkcs1v15Encrypt, password.as_bytes())?)
  ));
  let mfa = json_response(
    send(
      client
        .http
        .post("https://login.xjtu.edu.cn/cas/mfa/detect")
        .form(&[
          ("loginType", "passwordLogin"),
          ("username", username),
          ("password", encrypted.as_str()),
          ("fpVisitorId", ""),
        ])
        .timeout(Duration::from_secs(45)),
    )
    .await?,
  )
  .await?;
  ensure!(
    mfa["code"].as_i64() == Some(0),
    "统一认证拒绝登录；请在浏览器检查账号密码/验证码。为避免锁定账号，未自动重试"
  );
  ensure!(
    mfa["data"]["need"].as_bool() == Some(false),
    "统一认证要求 MFA/短信/扫码验证，请在浏览器完成验证，再用 login --cookie-file 导入 LMS Cookie；不会绕过验证"
  );
  let state = mfa["data"]["state"]
    .as_str()
    .context("MFA 返回缺少 state")?;
  fields.insert("username".into(), username.into());
  fields.insert("password".into(), encrypted.to_string());
  fields.insert("mfaState".into(), state.into());
  let r = send(
    client
      .http
      .post(cas)
      .form(&fields)
      .timeout(Duration::from_secs(45)),
  )
  .await?;
  ensure!(
    r.status().is_success() && r.url().origin() == client.base.origin(),
    "登录未完成，可能要求验证码；请在浏览器确认后导入 Cookie，未自动重试"
  );
  let profile = client.profile().await?;
  client.user_id = profile["id"].as_u64().context("登录后未获得用户 ID")?;
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  #[test]
  fn parses_only_password_form_and_decodes_entities() {
    let s = r#"<form id="other"><input name="x" value="no"></form><form id="fm1"><input name="execution" value="a&amp;b"><input name="_eventId" value="submit"><input type="checkbox" name="rememberMe"><input name="captcha"></form>"#;
    let f = login_fields(s).unwrap();
    assert_eq!(f["execution"], "a&b");
    assert!(!f.contains_key("rememberMe"));
    assert!(!f.contains_key("x"));
  }
  #[test]
  fn accepts_cas_unwrapped_pem_and_encrypts_like_jsencrypt() {
    use rsa::{RsaPrivateKey, pkcs8::EncodePublicKey};
    let private = RsaPrivateKey::new(&mut rand::rngs::OsRng, 1024).unwrap();
    let der = RsaPublicKey::from(&private).to_public_key_der().unwrap();
    let pem = format!(
      "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----",
      STANDARD.encode(der.as_bytes())
    );
    let public = parse_public_key(&pem).unwrap();
    let encrypted = public
      .encrypt(&mut rand::rngs::OsRng, Pkcs1v15Encrypt, b"example-only")
      .unwrap();
    assert_eq!(
      private.decrypt(Pkcs1v15Encrypt, &encrypted).unwrap(),
      b"example-only"
    );
  }
  #[test]
  fn never_sends_password_to_lookalike_host() {
    for u in [
      "https://login.xjtu.edu.cn.evil.test/cas/login",
      "http://login.xjtu.edu.cn/cas/login",
      "https://evil.test/cas/login",
    ] {
      assert!(check_cas(&Url::parse(u).unwrap()).is_err());
    }
    assert!(
      check_cas(&Url::parse("https://login.xjtu.edu.cn/cas/login?service=a").unwrap()).is_ok()
    );
  }
}
