//! The page shell, the theme and the style sheets the browser loads.

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

const THEME: &str = include_str!("../public/css/theme.css");

async fn get(path: &str) -> (StatusCode, String) {
    let response = ember_hub::server::web_app()
        .public_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/public"))
        .into_router()
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

fn attribute_values<'a>(html: &'a str, attribute: &str) -> Vec<&'a str> {
    html.split(&format!(" {attribute}=\""))
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .collect()
}

#[tokio::test]
async fn page_loads_surface_then_the_theme_from_this_origin() {
    let (status, html) = get("/").await;
    assert_eq!(status, StatusCode::OK);
    let links = attribute_values(&html, "href");
    let scripts = attribute_values(&html, "src");
    let surface = links
        .iter()
        .position(|h| h.starts_with("/_surface/") && h.ends_with(".css"))
        .expect("Surface style sheet");
    let theme = links
        .iter()
        .position(|h| h.starts_with("/css/theme.") && h.ends_with(".css"))
        .expect("theme style sheet");
    assert!(surface < theme);
    assert!(
        scripts.iter().any(|s| s.starts_with("/_surface/")),
        "{html}"
    );
    for url in links.iter().chain(&scripts) {
        assert!(url.starts_with('/') && !url.starts_with("//"), "{url}");
        let (status, body) = get(url).await;
        if *url != "/manifest.json" {
            assert_eq!(status, StatusCode::OK, "{url}");
        }
        if url.ends_with(".css") {
            assert!(
                !body.contains("@import") && !body.contains("url(http"),
                "{url}"
            );
        }
    }
}

const STYLE_SHEETS: [&str; 10] = [
    "theme", "base", "shell", "auth", "threads", "tasks", "agents", "memories", "widgets",
    "projects",
];

/// `/css/<name>.<16 hex digits>.css`
fn is_hashed(link: &str, name: &str) -> bool {
    link.strip_prefix(&format!("/css/{name}."))
        .and_then(|rest| rest.strip_suffix(".css"))
        .is_some_and(|hash| hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
}

async fn cache_control(path: &str) -> String {
    let response = ember_hub::server::web_app()
        .public_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/public"))
        .into_router()
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    response
        .headers()
        .get("cache-control")
        .map(|v| v.to_str().unwrap().to_owned())
        .unwrap_or_default()
}

/// A new version of a style sheet has a new URL, so a browser may keep it.
#[tokio::test]
async fn style_sheets_are_named_by_content_and_kept_by_the_browser() {
    let (_, html) = get("/").await;
    let links: Vec<&str> = attribute_values(&html, "href")
        .into_iter()
        .filter(|h| h.starts_with("/css/"))
        .collect();
    assert_eq!(links.len(), STYLE_SHEETS.len(), "{links:?}");
    for (link, name) in links.iter().zip(STYLE_SHEETS) {
        assert!(
            is_hashed(link, name),
            "{link} is not a hashed name of {name}.css"
        );
        assert!(cache_control(link).await.contains("immutable"), "{link}");
    }
}

/// The service worker, the scripts it shares with the page and the files of the
/// installed app are found by a fixed URL.
#[tokio::test]
async fn files_with_a_fixed_url_keep_their_name() {
    let (_, html) = get("/").await;
    for path in ["/manifest.json", "/icon.svg", "/firebase-bridge.js"] {
        assert!(html.contains(&format!("\"{path}\"")), "{path}: {html}");
    }
    for path in [
        "/manifest.json",
        "/icon.svg",
        "/firebase-bridge.js",
        "/firebase-messaging-sw.js",
        "/push-session.js",
    ] {
        assert!(!cache_control(path).await.contains("immutable"), "{path}");
        // No page names it by content, also not as a preload or a second script.
        let (stem, extension) = path.rsplit_once('.').unwrap();
        for rest in html.split(&format!("\"{stem}.")).skip(1) {
            assert!(
                rest.starts_with(&format!("{extension}\"")),
                "{path} has another name: {stem}.{}",
                rest.split('"').next().unwrap()
            );
        }
    }
}

/// A page of the version before asks for a hash that this server does not have.
#[tokio::test]
async fn a_stale_hashed_style_sheet_is_the_present_one_and_is_not_kept() {
    let path = "/css/theme.0000000000000000.css";
    let (status, body) = get(path).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, THEME);
    assert_eq!(cache_control(path).await, "no-cache");
}

#[tokio::test]
async fn the_page_for_an_unknown_path_names_style_sheets_by_content() {
    let (status, html) = get("/no-such-page").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let links: Vec<&str> = attribute_values(&html, "href")
        .into_iter()
        .filter(|h| h.starts_with("/css/"))
        .collect();
    assert_eq!(links.len(), STYLE_SHEETS.len(), "{links:?}");
    for (link, name) in links.iter().zip(STYLE_SHEETS) {
        assert!(is_hashed(link, name), "{link}");
    }
}

/// `--name: #rrggbb` declarations of the theme.
fn colour(name: &str) -> [f64; 3] {
    let start = THEME
        .find(&format!("{name}: #"))
        .unwrap_or_else(|| panic!("{name} is not set"));
    let hex = &THEME[start + name.len() + 3..][..6];
    [0, 2, 4].map(|i| f64::from(u8::from_str_radix(&hex[i..i + 2], 16).unwrap()) / 255.0)
}

fn luminance(rgb: [f64; 3]) -> f64 {
    let [r, g, b] = rgb.map(|c| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

#[test]
fn theme_is_dark_unlayered_and_yields_to_high_contrast() {
    assert!(THEME.contains("color-scheme: dark"));
    assert!(!THEME.contains("@layer"));
    assert!(THEME.contains("@media not (prefers-contrast: more)"));
    assert_eq!(
        colour("--md-sys-color-primary"),
        colour("--md-sys-color-surface-tint")
    );
}

#[test]
fn text_colours_have_at_least_4_5_to_1_contrast() {
    let surfaces = [
        "surface",
        "surface-container-low",
        "surface-container",
        "surface-container-high",
        "surface-container-highest",
    ];
    let mut pairs = Vec::new();
    for surface in surfaces {
        for text in [
            "on-surface",
            "on-surface-variant",
            "primary",
            "tertiary",
            "error",
        ] {
            pairs.push((text, surface));
        }
    }
    for role in ["primary", "secondary", "tertiary", "error"] {
        pairs.push((role, ""));
    }
    for (text, back) in pairs {
        let (text, back) = if back.is_empty() {
            (format!("on-{text}-container"), format!("{text}-container"))
        } else {
            (text.to_owned(), back.to_owned())
        };
        let a = luminance(colour(&format!("--md-sys-color-{text}")));
        let b = luminance(colour(&format!("--md-sys-color-{back}")));
        let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
        assert!(ratio >= 4.5, "{text} on {back}: {ratio:.2}");
    }
    for role in ["primary", "secondary", "tertiary", "error"] {
        let a = luminance(colour(&format!("--md-sys-color-on-{role}")));
        let b = luminance(colour(&format!("--md-sys-color-{role}")));
        assert!((a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5, "on-{role}");
    }
}

/// The browser must subscribe to the database the server writes to.
#[tokio::test]
async fn bridge_subscribes_to_the_configured_database() {
    let (status, js) = get("/firebase-bridge.js").await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        js.contains("getFirestore(state.app, cfg.firestore_database || \"(default)\")"),
        "getFirestore must be given the configured database"
    );
    assert!(
        js.contains("firestore_database: \"(default)\","),
        "the offline defaults must name the default database"
    );
}
