use std::{path::PathBuf, time::Duration};

use serde_json::Value;

pub(super) fn chromium() -> Option<PathBuf> {
    std::env::var_os("MT_REPORT_CHROME")
        .map(PathBuf::from)
        .or_else(|| {
            ["/usr/bin/chromium", "/usr/bin/google-chrome"]
                .into_iter()
                .map(PathBuf::from)
                .find(|path| path.is_file())
        })
}

// None 表示使用与服务端一同编译的日报页面。显式设置的路径总是优先。
fn assets_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("MT_REPORT_WEB_DIR") {
        return Some(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::var_os("MT_WEB_DIR") {
        return Some(PathBuf::from(dir).join("report"));
    }
    if cfg!(feature = "embed-report") {
        None
    } else {
        Some(PathBuf::from("web/dist/report"))
    }
}

/// 文件存在不代表容器允许运行浏览器。用固定数据实际生成一次 PDF，限时以免卡住启动。
pub async fn report_pdf_issue() -> Option<&'static str> {
    if let Some(issue) = prerequisites(chromium(), assets_dir()) {
        return Some(issue);
    }
    let data = serde_json::json!({"snapshot":{
        "title":"日报自检","timeZone":"UTC","tables":[],"members":[],"labels":{},
        "widgets":[{"id":"check","type":"text","title":"示例","source":{"text":"中文日报"},
                    "layout":{"x":0,"y":0,"w":6,"h":4}}],
        "items":[{"id":"check","data":{}}]
    }});
    match tokio::time::timeout(Duration::from_secs(6), render("2000-01-01", &data)).await {
        Ok(Ok(Some(_))) => None,
        Err(_) => Some("日报试渲染超时，请检查浏览器和系统负载"),
        _ => Some("日报试渲染失败，请检查浏览器执行权限、容器沙箱和日报资源"),
    }
}

fn prerequisites(browser: Option<PathBuf>, assets: Option<PathBuf>) -> Option<&'static str> {
    if !browser.is_some_and(|p| p.is_file()) {
        return Some("未找到浏览器，请检查 MT_REPORT_CHROME");
    }
    if let Some(assets) = assets
        && !["report.js", "report.css"]
            .iter()
            .all(|name| assets.join(name).is_file())
    {
        return Some("缺少日报脚本或样式，请检查 MT_REPORT_WEB_DIR");
    }
    None
}

#[test]
fn pdf_files_are_checked_independently() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_owned();
    assert!(
        prerequisites(None, Some(path.clone()))
            .unwrap()
            .contains("MT_REPORT_CHROME")
    );
    let browser = Some(std::env::current_exe().unwrap());
    std::fs::write(path.join("report.js"), "").unwrap();
    assert!(
        prerequisites(browser.clone(), Some(path.clone()))
            .unwrap()
            .contains("MT_REPORT_WEB_DIR")
    );
    std::fs::write(path.join("report.css"), "").unwrap();
    assert_eq!(prerequisites(browser, Some(path)), None);
}

pub(super) async fn render(day: &str, content: &Value) -> Result<Option<Vec<u8>>, String> {
    let Some(browser) = chromium() else {
        return Ok(None);
    };
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let input = dir.path().join("report.html");
    let output = dir.path().join("report.pdf");
    let body = if let Some(snapshot) = content.get("snapshot") {
        if let Some(assets) = assets_dir() {
            for asset in ["report.js", "report.css"] {
                tokio::fs::copy(assets.join(asset), dir.path().join(asset))
                    .await
                    .map_err(|e| format!("读取日报静态资源 {asset} 失败：{e}"))?;
            }
        } else {
            #[cfg(feature = "embed-report")]
            for (name, bytes) in [
                (
                    "report.js",
                    &include_bytes!("../../../web/dist/report/report.js")[..],
                ),
                (
                    "report.css",
                    &include_bytes!("../../../web/dist/report/report.css")[..],
                ),
            ] {
                tokio::fs::write(dir.path().join(name), bytes)
                    .await
                    .map_err(|e| e.to_string())?;
            }
        }
        snapshot_document(day, snapshot)
    } else {
        document(day, content)
    };
    tokio::fs::write(&input, body)
        .await
        .map_err(|e| e.to_string())?;
    let status = tokio::time::timeout(
        Duration::from_secs(45),
        tokio::process::Command::new(browser)
            .kill_on_drop(true)
            .args([
                "--headless",
                "--disable-gpu",
                "--disable-extensions",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--no-pdf-header-footer",
                "--virtual-time-budget=3000",
            ])
            .arg(format!(
                "--user-data-dir={}",
                dir.path().join("profile").display()
            ))
            .arg(format!("--print-to-pdf={}", output.display()))
            .arg(input)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status(),
    )
    .await
    .map_err(|_| "日报 PDF 生成超时".to_string())?
    .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("日报 PDF 渲染器退出失败".into());
    }
    let metadata = tokio::fs::metadata(&output)
        .await
        .map_err(|e| e.to_string())?;
    if metadata.len() > 12 * 1024 * 1024 {
        return Err("日报 PDF 超过 12 MiB".into());
    }
    let pdf = tokio::fs::read(output).await.map_err(|e| e.to_string())?;
    if !pdf.starts_with(b"%PDF-") {
        return Err("日报 PDF 文件无效".into());
    }
    Ok(Some(pdf))
}

fn snapshot_document(day: &str, snapshot: &Value) -> String {
    let payload = serde_json::json!({"day":day,"snapshot":snapshot})
        .to_string()
        .replace('<', "\\u003c");
    let nonce = mt_core::new_id();
    format!(
        r#"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'nonce-{nonce}'; style-src file: 'unsafe-inline'; img-src data:; font-src data:; connect-src 'none'; form-action 'none'; base-uri 'none'">
<link rel="stylesheet" href="report.css">
<style>
@page {{ size: A4 landscape; margin: 10mm }}
body {{ margin: 0; -webkit-print-color-adjust: exact; print-color-adjust: exact }}
[data-dashboard-snapshot] {{ font-family: "Noto Sans CJK SC", system-ui, sans-serif }}
</style></head><body>
<div id="report-root"></div>
<script type="application/json" id="report-data">{payload}</script>
<script nonce="{nonce}" src="report.js"></script>
</body></html>"#
    )
}

fn document(day: &str, content: &Value) -> String {
    fn escape(text: &str) -> String {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }
    let mut html = format!(
        r#"<!doctype html><html lang="zh-CN"><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">
<style>
@page {{ margin: 16mm }}
body {{ font: 12pt system-ui, "Noto Sans CJK SC", sans-serif; color: #202831 }}
h2 {{ font-size: 15pt; break-after: avoid }}
table {{ width: 100%; border-collapse: collapse }}
tr {{ break-inside: avoid }}
td {{ padding: 5px 8px; border-bottom: 1px solid #d7dee4; overflow-wrap: anywhere; white-space: pre-wrap }}
td:last-child {{ text-align: right }}
</style><h1>仪表盘日报 · {}</h1>"#,
        escape(day)
    );
    for card in content["cards"].as_array().into_iter().flatten() {
        html.push_str("<section><h2>");
        html.push_str(&escape(card["title"].as_str().unwrap_or_default()));
        html.push_str("</h2><table>");
        for row in card["rows"].as_array().into_iter().flatten() {
            let value = match &row["value"] {
                Value::Null => "—".into(),
                Value::String(value) => escape(value),
                value => escape(&value.to_string()),
            };
            html.push_str("<tr><td>");
            html.push_str(&escape(row["label"].as_str().unwrap_or_default()));
            html.push_str("</td><td>");
            html.push_str(&value);
            html.push_str("</td></tr>");
        }
        html.push_str("</table></section>");
    }
    html.push_str("</html>");
    html
}

#[test]
fn report_document_escapes_titles_and_cells() {
    let html = document(
        "2026-12-27",
        &serde_json::json!({"cards":[{"title":"<img src=x>","rows":[{"label":"<script>","value":"A & B"}]}]}),
    );
    assert!(html.contains("&lt;img src=x&gt;") && html.contains("&lt;script&gt;"));
    assert!(html.contains("A &amp; B") && !html.contains("<script>"));
}

#[tokio::test]
#[ignore = "requires a local Chromium configured by MT_REPORT_CHROME"]
async fn chromium_renders_report_pdf() {
    let bytes = render(
        "2026-12-27",
        &serde_json::json!({
            "cards": [{"title":"日报","rows":[{"label":"汇总","value":120}]}]
        }),
    )
    .await
    .unwrap()
    .expect("Chromium configured");
    assert!(bytes.starts_with(b"%PDF-") && bytes.len() > 1000);
}

#[tokio::test]
#[ignore = "requires the report web build, Chromium and pdftotext"]
async fn chromium_renders_snapshot_at_saved_positions() {
    assert_eq!(report_pdf_issue().await, None);
    let bytes = render("2026-12-27", &serde_json::json!({"snapshot":{
        "title":"SnapshotFixture","timeZone":"UTC","tables":[],"labels":{},"members":[],
        "widgets":[
            {"id":"left","type":"text","title":"Left widget","source":{"text":"Frozen text"},"layout":{"x":0,"y":0,"w":6,"h":4}},
            {"id":"right","type":"metric","title":"Right widget","source":{"aggregate":{"fn":"count"}},"layout":{"x":6,"y":0,"w":6,"h":4}},
            {"id":"chart","type":"bar","title":"Bar chart","source":{"groupBy":{"fieldId":"category"},"aggregate":{"fn":"count"}},"layout":{"x":0,"y":4,"w":12,"h":6}}
        ],
        "items":[
            {"id":"left","data":{}},
            {"id":"right","data":{"value":1234567}},
            {"id":"chart","data":{"points":[{"key":"alpha","label":"ChartAlpha","count":20,"agg":20},{"key":"beta","label":"ChartBeta","count":40,"agg":40}]}}
        ]
    }})).await.unwrap().expect("Chromium configured");
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), bytes).unwrap();
    let text = tokio::process::Command::new("pdftotext")
        .args(["-layout"])
        .arg(file.path())
        .arg("-")
        .output()
        .await
        .unwrap();
    assert!(text.status.success());
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.contains("SnapshotFixture") && text.contains("Frozen text"),
        "{text:?}"
    );
    assert!(
        text.lines()
            .any(|line| line.contains("Left widget") && line.contains("Right widget")),
        "{text:?}"
    );
    assert!(
        text.contains("1,234,567") || text.contains("1234567"),
        "{text:?}"
    );
    assert!(
        text.contains("ChartAlpha") && text.contains("ChartBeta"),
        "{text:?}"
    );
}
