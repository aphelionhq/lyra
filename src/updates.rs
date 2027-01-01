//! Check for releases without downloading or installing anything.
use std::time::Duration;

use semver::Version;
use serde::Deserialize;
use serde_json::{Value, json};
use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;

const ENDPOINT: &str = "https://api.github.com/repos/aphelionhq/ytm-desktop/releases/latest";
const REPOSITORY: &str = "https://github.com/aphelionhq/ytm-desktop/";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
}

fn release_info(current: &Version, release: Option<Release>) -> anyhow::Result<Value> {
    let Some(release) = release else {
        return Ok(json!({"current": current.to_string(), "latest": null, "available": false, "url": null}));
    };
    let latest = Version::parse(release.tag_name.strip_prefix('v').unwrap_or(&release.tag_name))?;
    let valid = release.html_url.starts_with(REPOSITORY)
        && url::Url::parse(&release.html_url).is_ok_and(|url| url.as_str().starts_with(REPOSITORY));
    anyhow::ensure!(valid, "release URL is outside the Lyra repository");
    Ok(
        json!({"current": current.to_string(), "latest": latest.to_string(), "available": latest.cmp_precedence(current).is_gt(), "url": release.html_url}),
    )
}

#[tauri::command]
pub async fn check_update(app: AppHandle, open: bool) -> Result<Value, String> {
    let current = &app.package_info().version;
    let result = async {
        let response = reqwest::Client::builder()
            .user_agent(format!("Lyra/{current}"))
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()?
            .get(ENDPOINT)
            .send()
            .await?;
        let release = if response.status() == reqwest::StatusCode::NOT_FOUND {
            None
        } else {
            anyhow::ensure!(response.status().is_success(), "GitHub returned {}", response.status());
            Some(response.json::<Release>().await?)
        };
        let info = release_info(current, release)?;
        if open
            && info["available"] == true
            && let Some(url) = info["url"].as_str()
        {
            app.opener().open_url(url, None::<&str>)?;
        }
        Ok::<_, anyhow::Error>(info)
    }
    .await;
    result.map_err(|error| {
        log::warn!("update check: {error}");
        error.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_precedence_and_accepts_missing_releases() {
        let current = Version::new(1, 9, 0);
        for (tag, available) in [("v1.10.0", true), ("v1.9.0-rc.1", false), ("1.9.0+new", false), ("v1.8.0", false)] {
            let release = Release { tag_name: tag.into(), html_url: format!("{REPOSITORY}releases/tag/{tag}") };
            assert_eq!(release_info(&current, Some(release)).unwrap()["available"], available);
        }
        assert_eq!(release_info(&current, None).unwrap(), json!({"current": "1.9.0", "latest": null, "available": false, "url": null}));
    }

    #[test]
    fn rejects_other_repositories_and_normalized_path_escape() {
        for url in [
            "https://evil.example/releases/tag/v2",
            "https://github.com/aphelionhq/ytm-desktop-fork/releases/",
            "https://github.com/aphelionhq/ytm-desktop/../../other/project/",
        ] {
            let release = Release { tag_name: "2.0.0".into(), html_url: url.into() };
            assert!(release_info(&Version::new(1, 0, 0), Some(release)).is_err());
        }
    }
}
