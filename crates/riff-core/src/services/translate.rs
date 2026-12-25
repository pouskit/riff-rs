use super::*;
use crate::secrets::SecretName;
use futures_util::FutureExt;
use futures_util::future::BoxFuture;

fn deepl_target_code(lang: &str) -> Option<&'static str> {
  Some(match lang {
    "en" => "EN",
    "ru" => "RU",
    "uk" => "UK",
    "de" => "DE",
    "fr" => "FR",
    "es" => "ES",
    "it" => "IT",
    "pt" => "PT",
    "pl" => "PL",
    "nl" => "NL",
    "ja" => "JA",
    "zh-CN" | "zh-TW" => "ZH",
    "ko" => "KO",
    "tr" => "TR",
    "sv" => "SV",
    "da" => "DA",
    "fi" => "FI",
    "cs" => "CS",
    "ro" => "RO",
    "hu" => "HU",
    "el" => "EL",
    "bg" => "BG",
    "id" => "ID",
    _ => return None,
  })
}

fn i18n_fix(lang: &str) -> Vec<(&'static str, &'static str)> {
  if lang == "ru" {
    vec![
      ("About", "О приложении"),
      ("About the artist", "Об исполнителе"),
      ("Follow", "Подписаться"),
      ("Following", "Вы подписаны"),
      ("Word", "Слово"),
      ("Line", "Строка"),
      ("Default output", "Устройство по умолчанию"),
      (
        "No local tracks in library yet.",
        "В библиотеке пока нет локальных треков.",
      ),
      ("Add files", "Добавить файлы"),
    ]
  } else {
    Vec::new()
  }
}

fn i18n_value_broken(value: Option<&Value>) -> bool {
  let Some(Value::String(s)) = value else {
    return true;
  };
  let v = s.trim();
  if v.is_empty() || v.contains('\u{FFFD}') {
    return true;
  }
  static RE: OnceLock<Regex> = OnceLock::new();
  let re = RE.get_or_init(|| Regex::new(r"(?i)https?://|linux\.do").expect("regex i18n"));
  re.is_match(v)
}

async fn query_official_deepl(
  client: &Http,
  text: &str,
  target: &str,
  key: &str,
) -> Result<Vec<String>, String> {
  let host = if key.ends_with(":fx") {
    "api-free.deepl.com"
  } else {
    "api.deepl.com"
  };
  let resp = client
    .post(format!("https://{host}/v2/translate"))
    .header(header::AUTHORIZATION, format!("DeepL-Auth-Key {key}"))
    .json(&json!({
      "text": text.split('\n').collect::<Vec<_>>(),
      "target_lang": target,
      "preserve_formatting": true
    }))
    .timeout(Duration::from_secs(9))
    .send()
    .await
    .map_err(|e| e.to_string())?;
  if resp.status() != 200 {
    return Err(format!("DeepL API HTTP {}", resp.status().as_u16()));
  }
  let data: Value = resp.json().await.map_err(|e| e.to_string())?;
  let arr = data
    .get("translations")
    .and_then(Value::as_array)
    .ok_or_else(|| "Invalid DeepL response".to_string())?;
  Ok(arr.iter().map(|t| value_to_string(t.get("text"))).collect())
}

async fn query_google_translate(client: &Http, text: &str, to: &str) -> Option<Vec<String>> {
  if text.is_empty() || to.is_empty() {
    return None;
  }
  let clean_to = to.split(['-', '_']).next().unwrap_or(to);
  let resp = client
    .post(format!(
      "https://translate.googleapis.com/translate_a/single?client=gtx&sl=auto&tl={}&dt=t",
      encode_uri_component(clean_to)
    ))
    .header(
      header::CONTENT_TYPE,
      "application/x-www-form-urlencoded;charset=UTF-8",
    )
    .header(
      header::USER_AGENT,
      "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/131.0.0.0 Safari/537.36",
    )
    .body(format!("q={}", encode_uri_component(text)))
    .timeout(Duration::from_secs(6))
    .send()
    .await
    .ok()?;
  if resp.status() != 200 {
    return None;
  }
  let data: Value = resp.json().await.ok()?;
  let parts = data.get(0)?.as_array()?;
  let joined: String = parts
    .iter()
    .map(|s| s.get(0).and_then(Value::as_str).unwrap_or(""))
    .collect();
  Some(joined.split('\n').map(|s| s.trim().to_string()).collect())
}

fn clean_translations(arr: Vec<String>) -> Vec<String> {
  arr
    .into_iter()
    .map(|s| {
      s.replace("__RIFF_BRAND__", "Riff")
        .replace("__RIFF_APP__", "Riff")
    })
    .filter(|s| {
      let low = s.to_lowercase();
      !s.is_empty()
        && !s.contains("linux.do")
        && !low.contains("http://")
        && !low.contains("https://")
    })
    .collect()
}

#[derive(Debug, PartialEq, Eq)]
enum Provider<'a> {
  DeepL { target: &'static str, key: &'a str },
  Google,
}

/// With a DeepL key, the text goes to DeepL or nowhere: whoever gives one did not choose Google.
fn provider<'a>(to: &str, api_key: &'a str) -> Result<Provider<'a>, String> {
  if api_key.is_empty() {
    return Ok(Provider::Google);
  }
  deepl_target_code(to)
    .map(|target| Provider::DeepL {
      target,
      key: api_key,
    })
    .ok_or_else(|| format!("DeepL does not translate to {to}"))
}

async fn call_translate(
  client: &Http,
  text: &str,
  to: &str,
  api_key: &str,
) -> Result<Vec<String>, String> {
  let safe = text.replace("Riff", "__RIFF_BRAND__");
  match provider(to, api_key)? {
    Provider::DeepL { target, key } => query_official_deepl(client, &safe, target, key).await,
    Provider::Google => query_google_translate(client, &safe, to)
      .await
      .ok_or_else(|| "translation service unavailable".to_string()),
  }
  .map(clean_translations)
}

/// Requests made line by line in one call, when a service answers with another number of lines.
const MAX_SINGLE_LINES: usize = 40;

/// Lines after translation. `partial`: some stayed as they were, the service did not answer for them.
#[derive(Debug, PartialEq, Eq)]
struct Translated {
  lines: Vec<String>,
  partial: bool,
}

/// Translates the lines by blocks. Blank lines are not sent; a line without translation stays as it is.
///
/// # Errors
/// That of the service, if it never answered.
async fn translate_lines<'a>(
  lines: &[String],
  // Boxed: with `AsyncFn`, the future is not `Send` enough for the caller (riff-app).
  call: impl Fn(String) -> BoxFuture<'a, Result<Vec<String>, String>>,
) -> Result<Translated, String> {
  let mut partial = false;
  let mut out: Vec<String> = lines
    .iter()
    .map(|line| {
      if line.trim().is_empty() {
        String::new()
      } else {
        line.clone()
      }
    })
    .collect();
  let mut chunks: Vec<Vec<usize>> = Vec::new();
  let mut length = 0;
  for (index, line) in out.iter().enumerate().filter(|(_, line)| !line.is_empty()) {
    let units = utf16_len(line) + 1;
    match chunks.last_mut() {
      Some(chunk) if length + units <= 1800 => {
        chunk.push(index);
        length += units;
      }
      _ => {
        chunks.push(vec![index]);
        length = units;
      }
    }
  }
  let mut singles = MAX_SINGLE_LINES;
  let mut answered = chunks.is_empty();
  let mut failure = String::new();
  for chunk in chunks {
    let block = chunk
      .iter()
      .map(|&index| lines[index].as_str())
      .collect::<Vec<_>>()
      .join("\n");
    match call(block).await {
      Ok(translated) if translated.len() == chunk.len() => {
        answered = true;
        for (index, text) in chunk.into_iter().zip(translated) {
          out[index] = text;
        }
      }
      Ok(_) => {
        answered = true;
        for index in chunk {
          if singles == 0 {
            partial = true;
            break;
          }
          singles -= 1;
          if let Ok(translated) = call(lines[index].clone()).await
            && let Some(text) = translated.into_iter().next()
          {
            out[index] = text;
          } else {
            partial = true;
          }
        }
      }
      Err(error) => {
        partial = true;
        failure = error;
      }
    }
  }
  if answered {
    Ok(Translated {
      lines: out,
      partial,
    })
  } else {
    Err(failure)
  }
}

/// Empty without a saved key. A vault that cannot be read may hold one: an error, or the text would go to Google.
/// A system without any vault cannot have saved a key.
fn stored_deepl_key(core: &Core) -> Result<String, String> {
  match core.auth.secrets.get(SecretName::DeeplKey) {
    Ok(key) => Ok(key.unwrap_or_default()),
    Err(error) if error.0 == "no store" => Ok(String::new()),
    Err(error) => Err(error.to_string()),
  }
}

fn utf16_len(s: &str) -> usize {
  s.encode_utf16().count()
}

pub async fn translate(core: &Core, params: Params) -> CoreResult {
  let body = &params.body;
  if body.len() > MAX_BODY_BYTES {
    return json_response(
      413,
      &json!({ "success": false, "error": "payload too large" }),
    );
  }
  let payload: Value = serde_json::from_slice(body).unwrap_or_else(|_| json!({}));
  let texts = if is_truthy(payload.get("texts")) {
    payload.get("texts")
  } else {
    payload.get("lines")
  };
  let to = if is_truthy(payload.get("targetLang")) {
    payload.get("targetLang")
  } else {
    payload.get("to")
  };
  let to = if is_truthy(to) {
    value_to_string(to)
  } else {
    "en".to_string()
  };
  let key_val = if is_truthy(payload.get("apiKey")) {
    payload.get("apiKey")
  } else {
    payload.get("deeplKey")
  };
  let api_key = value_to_string(key_val).trim().to_string();

  let lines: Vec<String> = match texts.and_then(Value::as_array) {
    Some(arr) if !arr.is_empty() => arr
      .iter()
      .map(|v| {
        v.as_str()
          .map(str::to_string)
          .unwrap_or_else(|| value_to_string(Some(v)))
      })
      .collect(),
    _ => return json_response(200, &json!({ "success": true, "translations": [] })),
  };
  if !core.translation_enabled() {
    return json_response(
      200,
      &json!({ "success": false, "error": "translation disabled", "translations": [] }),
    );
  }
  let api_key = if api_key.is_empty() {
    match stored_deepl_key(core) {
      Ok(key) => key,
      Err(error) => {
        return json_response(
          200,
          &json!({ "success": false, "error": error, "translations": [] }),
        );
      }
    }
  } else {
    api_key
  };

  let client = &core.net.translate_client;
  let (target, key) = (to.as_str(), api_key.as_str());
  let translated = translate_lines(&lines, |text| {
    async move { call_translate(client, &text, target, key).await }.boxed()
  })
  .await;
  match translated {
    Ok(Translated {
      lines,
      partial: false,
    }) => json_response(200, &json!({ "success": true, "translations": lines })),
    Ok(Translated { lines, .. }) => json_response(
      200,
      &json!({ "success": true, "partial": true, "translations": lines }),
    ),
    // As in Riff: without a translation, the lines come back as they are.
    Err(_) if api_key.is_empty() => json_response(
      200,
      &json!({ "success": true, "partial": true, "translations": lines }),
    ),
    Err(error) => json_response(
      200,
      &json!({ "success": false, "error": error, "translations": [] }),
    ),
  }
}

/// Dictionary written by an earlier version whose lines slid by one: a text with a URL never gets a translation
/// of its own, so the one it has here belongs to another text, like those that follow.
fn is_shifted(content: &str) -> bool {
  serde_json::from_str::<Map<String, Value>>(content).is_ok_and(|dict| {
    dict.iter().any(|(text, translation)| {
      text.contains("http://")
        && translation
          .as_str()
          .is_some_and(|translation| !translation.contains("http"))
    })
  })
}

pub fn cleanup_i18n_dir() {
  let dir = paths::resolve_data_dir().join("i18n");
  let _ = fs::create_dir_all(&dir);
  if let Ok(entries) = fs::read_dir(&dir) {
    for entry in entries.flatten() {
      if let Ok(content) = fs::read_to_string(entry.path())
        && (content.contains("linux.do") || is_shifted(&content))
      {
        let _ = fs::remove_file(entry.path());
      }
    }
  }
}

pub async fn i18n_batch(core: &Core, params: Params) -> CoreResult {
  let body = &params.body;
  if body.len() > MAX_BODY_BYTES {
    return json_response(
      413,
      &json!({ "success": false, "error": "payload too large" }),
    );
  }
  let payload: Value = serde_json::from_slice(body).unwrap_or_else(|_| json!({}));
  let key_val = if is_truthy(payload.get("apiKey")) {
    payload.get("apiKey")
  } else {
    payload.get("deeplKey")
  };
  let api_key = value_to_string(key_val).trim().to_string();
  let target = ["target", "targetLang", "to"]
    .iter()
    .find_map(|k| payload.get(*k).filter(|v| is_truthy(Some(v))))
    .map(|v| value_to_string(Some(v)))
    .unwrap_or_else(|| "en".to_string());
  let texts: Vec<Value> = payload
    .get("texts")
    .and_then(Value::as_array)
    .cloned()
    .unwrap_or_default();
  let safe_lang: String = target
    .chars()
    .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
    .collect();
  let lang_file = paths::resolve_data_dir()
    .join("i18n")
    .join(format!("{safe_lang}.json"));
  let mut dict = read_json_map(&lang_file);
  let mut dirty = false;
  if safe_lang != "en" {
    let broken_keys: Vec<String> = dict
      .iter()
      .filter(|(k, v)| v.as_str() == Some(k.as_str()) || i18n_value_broken(Some(v)))
      .map(|(k, _)| k.clone())
      .collect();
    for k in broken_keys {
      dict.remove(&k);
      dirty = true;
    }
  }
  let apply_fix = |dict: &mut Map<String, Value>| {
    for (k, v) in i18n_fix(&safe_lang) {
      dict.insert(k.to_string(), json!(v));
    }
  };
  apply_fix(&mut dict);

  let mut missing: Vec<String> = Vec::new();
  for t in &texts {
    if let Some(s) = t.as_str()
      && !s.trim().is_empty()
      && !is_truthy(dict.get(s))
      && !missing.iter().any(|m| m == s)
    {
      missing.push(s.to_string());
    }
  }

  if !missing.is_empty() {
    let mut changed = false;
    if safe_lang == "en" {
      for s in &missing {
        dict.insert(s.clone(), json!(s));
        changed = true;
      }
    } else if core.translation_enabled() {
      let api_key = if api_key.is_empty() {
        stored_deepl_key(core)
      } else {
        Ok(api_key)
      };
      if let Ok(api_key) = api_key {
        let client = &core.net.translate_client;
        let (target, key) = (safe_lang.as_str(), api_key.as_str());
        for batch in missing.chunks(25) {
          let translated = translate_lines(batch, |text| {
            async move { call_translate(client, &text, target, key).await }.boxed()
          })
          .await;
          for (src, tr) in batch
            .iter()
            .zip(translated.map(|done| done.lines).unwrap_or_default())
          {
            let tr = tr.trim();
            // An unchanged text was not translated: asked again next time.
            if !tr.is_empty() && tr != src && !i18n_value_broken(Some(&json!(tr))) {
              dict.insert(src.clone(), json!(tr));
              changed = true;
            }
          }
        }
      }
      apply_fix(&mut dict);
    }
    if changed || dirty {
      write_json_map(&lang_file, &dict);
    }
  } else if dirty {
    write_json_map(&lang_file, &dict);
  }

  let translations: Vec<Value> = texts
    .iter()
    .map(|s| {
      let looked = s.as_str().and_then(|k| dict.get(k));
      if !i18n_value_broken(looked) {
        looked.cloned().unwrap_or_else(|| s.clone())
      } else {
        s.clone()
      }
    })
    .collect();
  json_response(
    200,
    &json!({ "success": true, "translations": translations }),
  )
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::cell::RefCell;
  use std::future::ready;

  fn lines(texts: &[&str]) -> Vec<String> {
    texts.iter().map(ToString::to_string).collect()
  }

  #[test]
  fn a_deepl_key_never_falls_back_to_google() {
    assert_eq!(provider("fr", ""), Ok(Provider::Google));
    assert_eq!(
      provider("fr", "k"),
      Ok(Provider::DeepL {
        target: "FR",
        key: "k"
      })
    );
    assert!(provider("tlh", "k").is_err());
  }

  #[tokio::test]
  async fn a_service_that_fails_is_asked_once_per_block_and_reported() {
    let calls = RefCell::new(0);
    let result = translate_lines(&lines(&["a", "b", "c"]), |_| {
      *calls.borrow_mut() += 1;
      ready(Err("DeepL API HTTP 456".to_string())).boxed()
    })
    .await;
    assert_eq!(result, Err("DeepL API HTTP 456".to_string()));
    assert_eq!(*calls.borrow(), 1);
  }

  #[tokio::test]
  async fn blank_lines_are_not_sent_and_keep_their_place() {
    let sent = RefCell::new(Vec::new());
    let result = translate_lines(&lines(&["a", " ", "b"]), |text| {
      sent.borrow_mut().push(text.clone());
      ready(Ok(text.split('\n').map(str::to_uppercase).collect())).boxed()
    })
    .await;
    let whole = Translated {
      lines: lines(&["A", "", "B"]),
      partial: false,
    };
    assert_eq!(result, Ok(whole));
    assert_eq!(*sent.borrow(), lines(&["a\nb"]));
  }

  #[tokio::test]
  async fn the_line_by_line_fallback_is_bounded() {
    let many: Vec<String> = (0..500).map(|n| format!("line {n}")).collect();
    let calls = RefCell::new(0);
    let result = translate_lines(&many, |text| {
      *calls.borrow_mut() += 1;
      ready(Ok(vec![format!("t:{}", text.lines().next().unwrap_or(""))])).boxed()
    })
    .await
    .unwrap();
    assert!(
      *calls.borrow() <= MAX_SINGLE_LINES + 5,
      "{}",
      calls.borrow()
    );
    assert_eq!(result.lines[0], "t:line 0");
    assert_eq!(result.lines[499], "line 499");
    assert!(result.partial, "the lines over the limit are said");
  }

  #[tokio::test]
  async fn a_block_without_answer_among_others_is_said() {
    let many: Vec<String> = (0..500).map(|n| format!("line {n}")).collect();
    let calls = RefCell::new(0);
    let result = translate_lines(&many, |text| {
      *calls.borrow_mut() += 1;
      let answer = if *calls.borrow() == 2 {
        Err("HTTP 429".to_string())
      } else {
        Ok(text.split('\n').map(str::to_uppercase).collect())
      };
      ready(answer).boxed()
    })
    .await
    .unwrap();
    assert!(result.partial);
    assert_eq!(result.lines[0], "LINE 0");
  }

  #[test]
  fn a_dictionary_whose_lines_slid_is_recognized() {
    assert!(is_shifted(
      r#"{"Open http://127.0.0.1/x":"Verbunden","Connected":"Konto"}"#
    ));
    assert!(!is_shifted(
      r#"{"Open http://127.0.0.1/x":"Open http://127.0.0.1/x"}"#
    ));
    assert!(!is_shifted(r#"{"Connected":"Verbunden"}"#));
  }
}
