//! Online queries are explicit. Never retry a text with a different provider.
use crate::{
    i18n::tr,
    platform::{credentials, http},
    storage,
};
use serde_json::{Value, json};
use std::{io, path::PathBuf, time::Duration};
use url::Url;

fn path() -> io::Result<PathBuf> {
    Ok(storage::data_directory()?.join("google-translation.bin"))
}

pub fn configured() -> bool {
    path().is_ok_and(|p| p.is_file())
}

pub fn remove() -> io::Result<()> {
    match std::fs::remove_file(path()?) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn key() -> Result<Option<String>, &'static str> {
    fn read() -> io::Result<Option<String>> {
        let data = match std::fs::read(path()?) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        let plain = credentials::unprotect(&data)?;
        String::from_utf8(plain).map(Some).map_err(io::Error::other)
    }
    read().map_err(|_| {
        tr(
            "无法读取密钥，请重新配置",
            "Cannot read key. Configure it again.",
        )
    })
}

pub async fn test_and_save(input: String) -> Result<String, &'static str> {
    let candidate = if input.is_empty() {
        key()?.ok_or(tr("请先输入 API Key", "Enter an API key first"))?
    } else {
        input
    };
    let result = translate("记账", "en", &candidate).await?;
    let save = || -> io::Result<()> {
        let file = path()?;
        std::fs::create_dir_all(storage::data_directory()?)?;
        storage::write_atomic(&file, &credentials::protect(candidate.as_bytes())?)
    };
    save().map_err(|_| {
        tr(
            "连接成功，但密钥保存失败",
            "Connected but could not save key",
        )
    })?;
    Ok(result)
}

pub fn target(text: &str) -> &'static str {
    if text.chars().any(|c| matches!(c, 'ぁ'..='ヿ' | '가'..='힣')) {
        return "zh-CN";
    }
    if text.chars().any(|c| matches!(c, '㐀'..='鿿' | '𠀀'..='𯨟')) {
        "en"
    } else {
        "zh-CN"
    }
}

pub async fn lookup(text: &str, to: &str) -> Result<String, &'static str> {
    let secret = key()?.ok_or(tr(
        "请先配置 Google API Key",
        "Configure a Google API key first",
    ))?;
    translate(text, to, &secret).await
}

async fn translate(text: &str, to: &str, secret: &str) -> Result<String, &'static str> {
    if text.len() > 15000 {
        return Err(tr(
            "文本过长，请分段翻译",
            "Text too long. Split it into shorter parts.",
        ));
    }
    if secret.is_empty()
        || !secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(tr("密钥格式不正确", "Invalid key format"));
    }
    let url = Url::parse("https://translation.googleapis.com/language/translate/v2").unwrap();
    let headers = [
        ("X-Goog-Api-Key", secret),
        ("Content-Type", "application/json; charset=utf-8"),
    ];
    let body = json!({"q":text,"target":to,"format":"text"})
        .to_string()
        .into_bytes();
    let send = async {
        let mut response = http::request(&url, "POST", &headers, body, None).await?;
        let mut bytes = Vec::new();
        while bytes.len() <= 512 * 1024 {
            let part = response.read().await?;
            if part.is_empty() {
                return Ok((response.status, bytes));
            }
            bytes.extend(part);
        }
        Err(io::Error::other("response too large"))
    };
    let timeout = async {
        async_io::Timer::after(Duration::from_secs(12)).await;
        Err(io::Error::from(io::ErrorKind::TimedOut))
    };
    let (status, bytes) = futures_lite::future::race(send, timeout)
        .await
        .map_err(|_| {
            tr(
                "连接失败或超时，请检查网络后重试",
                "Connection failed or timed out. Check your network.",
            )
        })?;
    parse(status, &bytes)
}

fn parse(status: u32, bytes: &[u8]) -> Result<String, &'static str> {
    let v: Value = serde_json::from_slice(bytes).unwrap_or_default();
    let reason = v["error"]["details"][0]["reason"].as_str().unwrap_or("");
    if status == 429 {
        return Err(tr(
            "请求受限或配额已用完，请稍后再试",
            "Rate limit or quota exceeded. Try later.",
        ));
    }
    if status != 200 {
        return Err(match reason {
            "SERVICE_DISABLED" => tr(
                "请在 Google Cloud 启用 Cloud Translation API",
                "Enable Cloud Translation API",
            ),
            "BILLING_DISABLED" => tr(
                "请在 Google Cloud 开通结算",
                "Enable billing in Google Cloud",
            ),
            "API_KEY_INVALID" => tr("API Key 无效，请检查密钥", "Invalid API key"),
            _ if status == 403 => tr(
                "访问被拒绝，请检查 API 限制、结算和权限",
                "Check API restrictions, billing and permissions",
            ),
            _ => tr(
                "Google 拒绝请求，请检查密钥和服务配置",
                "Check the key and Google Cloud configuration",
            ),
        });
    }
    v["data"]["translations"][0]["translatedText"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .ok_or(tr(
            "Google 未返回译文，请重试",
            "Google returned no translation. Try again.",
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn languages_and_responses() {
        assert_eq!(target("记账"), "en");
        assert_eq!(target("bookkeeping"), "zh-CN");
        assert_eq!(target("日本語です"), "zh-CN");
        assert_eq!(
            parse(
                200,
                br#"{"data":{"translations":[{"translatedText":"Bookkeeping"}]}}"#
            )
            .unwrap(),
            "Bookkeeping"
        );
        for status in [200, 403, 429] {
            assert!(parse(status, b"{}").is_err());
        }
    }
}
