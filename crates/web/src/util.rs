//! Small browser helpers: timers, time formatting, icons, scrolling.

pub fn icon(name: &str) -> String {
    let p = match name {
        "mail" => r#"<rect x="3" y="5" width="18" height="14" rx="3"/><path d="m4 7 8 6 8-6"/>"#,
        "inbox" => r#"<path d="M4 5h16l2 9v5H2v-5z M2 14h6l2 3h4l2-3h6"/>"#,
        "star" => r#"<path d="m12 3 2.8 5.7 6.2.9-4.5 4.4 1 6.2-5.5-2.9-5.5 2.9 1-6.2L3 9.6l6.2-.9z"/>"#,
        "send" => r#"<path d="m22 2-7 20-4-9-9-4 20-7ZM22 2 11 13"/>"#,
        "archive" => r#"<rect x="3" y="4" width="18" height="4" rx="1"/><path d="M5 8v12h14V8m-9 4h4"/>"#,
        "settings" => r#"<circle cx="12" cy="12" r="3"/><path d="m9 3-.8 2.5L6 7l-2.6-.4L2 10l2 2-2 2 1.4 3.4L6 17l2.2 1.5L9 21h6l.8-2.5L18 17l2.6.4L22 14l-2-2 2-2-1.4-3.4L18 7l-2.2-1.5L15 3z"/>"#,
        "pen" => r#"<path d="M12 19h8M4 20l1-5L16 4l4 4L9 19z M14 6l4 4"/>"#,
        "search" => r#"<circle cx="10.5" cy="10.5" r="6.5"/><path d="m16 16 4 4"/>"#,
        "plus" => r#"<path d="M12 5v14M5 12h14"/>"#,
        "chevron" => r#"<path d="m9 5 7 7-7 7"/>"#,
        "left" => r#"<path d="m15 5-7 7 7 7"/>"#,
        "refresh" => r#"<path d="M20 11a8 8 0 1 0-2 6m2-12v6h-6"/>"#,
        "menu" => r#"<path d="M3 6h18M3 12h18M3 18h18"/>"#,
        "switch" => r#"<path d="M4 8h15m-4-4 4 4-4 4M20 16H5m4-4-4 4 4 4"/>"#,
        "back" => r#"<path d="M20 12H4m7-7-7 7 7 7"/>"#,
        "reply" => r#"<path d="m10 5-7 6 7 6v-4h3c4 0 6 2 8 5-1-7-4-10-11-9z"/>"#,
        "replyAll" => r#"<path d="m11 5-7 6 7 6v-4h3c3 0 5 2 7 5-1-7-4-10-10-9zM3 8l-3 3 3 3"/>"#,
        "forward" => r#"<path d="m14 5 7 6-7 6v-4h-3c-4 0-6 2-8 5 1-7 4-10 11-9z"/>"#,
        "tag" => r#"<path d="M3 4h8l10 10-7 7L3 10z"/><circle cx="7.5" cy="8" r="1"/>"#,
        "close" => r#"<path d="m6 6 12 12M18 6 6 18"/>"#,
        "trash" => r#"<path d="M4 7h16M10 11v6m4-6v6M6 7l1 13h10l1-13M9 7V4h6v3"/>"#,
        "spam" => r#"<path d="M12 3 2 20h20zM12 10v4m0 3v.5"/>"#,
        "user" => r#"<circle cx="12" cy="8" r="4"/><path d="M4 21c1-4 4-6 8-6s7 2 8 6"/>"#,
        "bot" => r#"<rect x="4" y="8" width="16" height="12" rx="3"/><path d="M12 4v4M9 13v1.5M15 13v1.5M9.5 17.5h5M2 13v3M22 13v3"/><circle cx="12" cy="3.5" r="1"/>"#,
        "key" => r#"<circle cx="8" cy="15" r="4"/><path d="m11 12 9-9M17 6l3 3M15 8l2 2"/>"#,
        "copy" => r#"<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V6a2 2 0 0 1 2-2h9"/>"#,
        "file" => r#"<path d="M6 3h8l5 5v13H6z M14 3v5h5"/>"#,
        "clip" => r#"<path d="m20 11-8 8a5 5 0 0 1-7-7l9-9a3.5 3.5 0 0 1 5 5l-9 9a2 2 0 0 1-3-3l8-8"/>"#,
        "draft" => r#"<path d="M5 3h10l4 4v14H5z M9 13h6m-6 4h4"/>"#,
        "assign" => r#"<circle cx="9" cy="8" r="4"/><path d="M2 21c1-4 3-6 7-6 2 0 3 .5 4 1.2M17 14v6m-3-3h6"/>"#,
        "logout" => r#"<path d="M15 4h4v16h-4M10 17l5-5-5-5m5 5H3"/>"#,
        "shield" => r#"<path d="M12 3 4 6v6c0 5 3.5 8 8 9 4.5-1 8-4 8-9V6z"/>"#,
        "keyboard" => r#"<rect x="2" y="6" width="20" height="12" rx="2"/><path d="M6 10h1m3 0h1m3 0h1m3 0h1M7 14h10"/>"#,
        "check" => r#"<path d="m5 12 5 5 9-10"/>"#,
        "external" => r#"<path d="M14 4h6v6M20 4l-9 9M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5"/>"#,
        "users" => r#"<circle cx="9" cy="8" r="3.5"/><path d="M2.5 20c.8-3.5 3.3-5.5 6.5-5.5s5.7 2 6.5 5.5M16 4.5a3.5 3.5 0 0 1 0 7M18 14.8c1.8.7 3 2.5 3.5 5.2"/>"#,
        "server" => r#"<rect x="3" y="4" width="18" height="7" rx="2"/><rect x="3" y="13" width="18" height="7" rx="2"/><path d="M7 7.5h.01M7 16.5h.01"/>"#,
        "list" => r#"<path d="M8 6h13M8 12h13M8 18h13M3.5 6h.01M3.5 12h.01M3.5 18h.01"/>"#,
        "bold" => r#"<path d="M7 5h6a3.5 3.5 0 0 1 0 7H7zM7 12h7a3.5 3.5 0 0 1 0 7H7z"/>"#,
        "italic" => r#"<path d="M10 5h8M6 19h8M14 5l-4 14"/>"#,
        "underline" => r#"<path d="M7 4v7a5 5 0 0 0 10 0V4M5 20h14"/>"#,
        "strike" => r#"<path d="M5 12h14M16 7a4 3 0 0 0-8 0c0 4 8 3 8 7a4 3 0 0 1-8 0"/>"#,
        "ul" => r#"<path d="M9 6h11M9 12h11M9 18h11M4.5 6h.01M4.5 12h.01M4.5 18h.01"/>"#,
        "ol" => r#"<path d="M10 6h10M10 12h10M10 18h10M4 5l1.5-1V9M3.5 14.5a1.5 1.5 0 1 1 2.5 1L3.5 19H6"/>"#,
        "quote" => r#"<path d="M5 17c0-4 1-8 5-10M14 17c0-4 1-8 5-10M5 17h4v-4H5zM14 17h4v-4h-4z"/>"#,
        "link" => r#"<path d="M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1"/>"#,
        "clear" => r#"<path d="M6 5h12M12 5l-3 14M4 20l16-16"/>"#,
        "expand" => r#"<path d="M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5"/>"#,
        "shrink" => r#"<path d="M9 4v5H4M15 4v5h5M9 20v-5H4M15 20v-5h5"/>"#,
        "sun" => r#"<circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/>"#,
        "moon" => r#"<path d="M20 14.5A8 8 0 0 1 9.5 4a8 8 0 1 0 10.5 10.5z"/>"#,
        "monitor" => r#"<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/>"#,
        "sidebar" => r#"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M9 4v16"/>"#,
        "page" => r#"<rect x="4" y="3" width="16" height="18" rx="2"/><path d="M8 8h8M8 12h8M8 16h5"/>"#,
        "split" => r#"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M10 4v16M5.5 8h2M5.5 11h2M5.5 14h2"/>"#,
        "tabs" => r#"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9h18M9 4v5"/>"#,
        "globe" => r#"<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c3 3.5 3 14.5 0 18M12 3c-3 3.5-3 14.5 0 18"/>"#,
        "help" => r#"<circle cx="12" cy="12" r="9"/><path d="M9.5 9a2.5 2.5 0 1 1 3.5 2.3c-.6.3-1 .9-1 1.7M12 17h.01"/>"#,
        "image" => r#"<rect x="3" y="4" width="18" height="16" rx="2"/><circle cx="9" cy="10" r="2"/><path d="m21 16-5-5-9 9"/>"#,
        "palette" => r#"<path d="M4 19h16"/><path d="m7 15 5-11 5 11M8.8 11h6.4"/>"#,
        "align-left" => r#"<path d="M4 6h16M4 10h10M4 14h16M4 18h10"/>"#,
        "align-center" => r#"<path d="M4 6h16M7 10h10M4 14h16M7 18h10"/>"#,
        "align-right" => r#"<path d="M4 6h16M10 10h10M4 14h16M10 18h10"/>"#,
        "indent" => r#"<path d="M10 6h10M10 12h10M10 18h10M4 9l3 3-3 3"/>"#,
        "outdent" => r#"<path d="M10 6h10M10 12h10M10 18h10M7 9l-3 3 3 3"/>"#,
        "eye" => r#"<path d="M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/>"#,
        "dots-v" => r#"<circle cx="12" cy="5" r="1.3"/><circle cx="12" cy="12" r="1.3"/><circle cx="12" cy="19" r="1.3"/>"#,
        "dots" => r#"<circle cx="5" cy="12" r="1.3"/><circle cx="12" cy="12" r="1.3"/><circle cx="19" cy="12" r="1.3"/>"#,
        "activity" => r#"<path d="M3 12h4l3-8 4 16 3-8h4"/>"#,
        "sliders" => r#"<path d="M4 6h10M18 6h2M4 12h4M12 12h8M4 18h12M20 18h0"/><circle cx="16" cy="6" r="2"/><circle cx="10" cy="12" r="2"/><circle cx="18" cy="18" r="2"/>"#,
        "verified" => r#"<path d="M12 2.5l2.4 1.8 3-.2.9 2.9 2.4 1.8-1 2.8 1 2.8-2.4 1.8-.9 2.9-3-.2L12 21.5l-2.4-1.8-3 .2-.9-2.9-2.4-1.8 1-2.8-1-2.8 2.4-1.8.9-2.9 3 .2z"/><path d="m8.5 12 2.4 2.4 4.6-4.8"/>"#,
        "alert" => r#"<path d="M12 3 2 20h20L12 3z"/><path d="M12 10v4.5M12 17.5v.01"/>"#,
        "camera" => r#"<path d="M4 8h3l2-3h6l2 3h3v11H4z"/><circle cx="12" cy="13" r="3.5"/>"#,
        "bell" => r#"<path d="M6 16v-5a6 6 0 0 1 12 0v5l1.5 2h-15z"/><path d="M10 20.5a2 2 0 0 0 4 0"/>"#,
        "clock" => r#"<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>"#,
        "overview" => r#"<rect x="3" y="4" width="18" height="6" rx="1.5"/><rect x="3" y="14" width="18" height="6" rx="1.5"/><path d="M7 7h6M7 17h6"/>"#,
        "chart" => r#"<path d="M4 20h16"/><path d="M7 16v-5M12 16V7M17 16v-8"/>"#,
        _ => r#"<circle cx="12" cy="12" r="2"/>"#,
    };
    format!(
        r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">{p}</svg>"#
    )
}

pub const LOGO: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 40" width="34" height="34" aria-hidden="true"><rect x="4" y="8" width="27" height="23" rx="6" fill="#d3c7f7" transform="rotate(-17 17 20)"/><g transform="rotate(8 22 21)"><rect x="9" y="10" width="27" height="23" rx="6" fill="#4b388e"/><rect x="15" y="16" width="15" height="11" rx="2.5" fill="none" stroke="#fff" stroke-width="1.5"/><path d="m16 18 6.5 4.5L29 18" fill="none" stroke="#fff" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5"/></g></svg>"##;

/// Runs `f` after `ms` milliseconds (browser only).
pub fn after(ms: u32, f: impl FnOnce() + 'static) {
    #[cfg(feature = "hydrate")]
    {
        gloo_timers::callback::Timeout::new(ms, f).forget();
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = (ms, f);
    }
}

pub fn now_ms() -> i64 {
    #[cfg(feature = "hydrate")]
    {
        js_sys::Date::now() as i64
    }
    #[cfg(not(feature = "hydrate"))]
    {
        0
    }
}

/// Gmail-style list time: "10:42 AM", "Yesterday", "Mon", "Nov 25", "Nov 25, 2025".
pub fn list_time(ms: i64) -> String {
    #[cfg(feature = "hydrate")]
    {
        use js_sys::Date;
        let d = Date::new(&wasm_bindgen::JsValue::from_f64(ms as f64));
        let now = Date::new_0();
        let same_day = |a: &Date, b: &Date| a.get_full_year() == b.get_full_year() && a.get_month() == b.get_month() && a.get_date() == b.get_date();
        let months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        let days = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        if same_day(&d, &now) {
            return clock(&d);
        }
        let yesterday = Date::new(&wasm_bindgen::JsValue::from_f64(now.get_time() - 86_400_000.0));
        if same_day(&d, &yesterday) {
            return "Yesterday".into();
        }
        let age_days = (now.get_time() - d.get_time()) / 86_400_000.0;
        if (0.0..6.0).contains(&age_days) {
            return days[d.get_day() as usize].into();
        }
        if d.get_full_year() == now.get_full_year() {
            return format!("{} {}", months[d.get_month() as usize], d.get_date());
        }
        format!("{} {}, {}", months[d.get_month() as usize], d.get_date(), d.get_full_year())
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = ms;
        String::new()
    }
}

/// "Today", "Yesterday" or the date, for "last active" columns.
pub fn day_label(ms: i64) -> String {
    #[cfg(feature = "hydrate")]
    {
        use js_sys::Date;
        let d = Date::new(&wasm_bindgen::JsValue::from_f64(ms as f64));
        let now = Date::new_0();
        let same_day = |a: &Date, b: &Date| a.get_full_year() == b.get_full_year() && a.get_month() == b.get_month() && a.get_date() == b.get_date();
        if same_day(&d, &now) {
            return "Today".into();
        }
        let yesterday = Date::new(&wasm_bindgen::JsValue::from_f64(now.get_time() - 86_400_000.0));
        if same_day(&d, &yesterday) {
            return "Yesterday".into();
        }
        let months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        if d.get_full_year() == now.get_full_year() {
            return format!("{} {}", months[d.get_month() as usize], d.get_date());
        }
        format!("{} {}, {}", months[d.get_month() as usize], d.get_date(), d.get_full_year())
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = ms;
        String::new()
    }
}

#[cfg(feature = "hydrate")]
fn clock(d: &js_sys::Date) -> String {
    let h = d.get_hours();
    let m = d.get_minutes();
    let (h12, ap) = match h {
        0 => (12, "AM"),
        1..=11 => (h, "AM"),
        12 => (12, "PM"),
        _ => (h - 12, "PM"),
    };
    format!("{h12}:{m:02} {ap}")
}

/// Thread view time: "Dec 2, 10:42 AM (40 minutes ago)"; future times read
/// "(in 3 days)", and other years add the year.
pub fn full_time(ms: i64) -> String {
    #[cfg(feature = "hydrate")]
    {
        let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms as f64));
        let months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        let diff = (ms - now_ms()) / 60_000;
        let future = diff > 0;
        let mins = diff.abs();
        let amount = if mins < 60 {
            format!("{mins} minute{}", if mins == 1 { "" } else { "s" })
        } else if mins < 60 * 24 {
            let h = mins / 60;
            format!("{h} hour{}", if h == 1 { "" } else { "s" })
        } else {
            let dd = mins / 1440;
            format!("{dd} day{}", if dd == 1 { "" } else { "s" })
        };
        let rel = if mins < 1 { "just now".to_string() } else if future { format!("in {amount}") } else { format!("{amount} ago") };
        let year = if d.get_full_year() != js_sys::Date::new_0().get_full_year() { format!(" {}", d.get_full_year()) } else { String::new() };
        format!("{} {}{year}, {} ({rel})", months[d.get_month() as usize], d.get_date(), clock(&d))
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = ms;
        String::new()
    }
}

pub fn human_size(b: i64) -> String {
    if b < 1024 {
        format!("{b} B")
    } else if b < 1024 * 1024 {
        format!("{} KB", b / 1024)
    } else if b < 1024 * 1024 * 1024 {
        format!("{:.1} MB", b as f64 / 1_048_576.0)
    } else if b < 1024_i64.pow(4) {
        format!("{:.1} GB", b as f64 / 1_073_741_824.0)
    } else {
        format!("{:.2} TB", b as f64 / 1_099_511_627_776.0)
    }
}

pub fn scroll_y() -> f64 {
    #[cfg(feature = "hydrate")]
    {
        web_sys::window().and_then(|w| w.scroll_y().ok()).unwrap_or(0.0)
    }
    #[cfg(not(feature = "hydrate"))]
    {
        0.0
    }
}

pub fn scroll_top() {
    #[cfg(feature = "hydrate")]
    {
        if let Some(w) = web_sys::window() {
            w.scroll_to_with_x_and_y(0.0, 0.0);
        }
    }
}

pub fn scroll_to(y: f64) {
    #[cfg(feature = "hydrate")]
    {
        if let Some(w) = web_sys::window() {
            w.scroll_to_with_x_and_y(0.0, y);
        }
    }
    #[cfg(not(feature = "hydrate"))]
    let _ = y;
}

/// Scrolls an element (a scrolling pane) back to its top.
pub fn scroll_el_top(id: &str) {
    #[cfg(feature = "hydrate")]
    {
        if let Some(el) = web_sys::window().and_then(|w| w.document()).and_then(|d| d.get_element_by_id(id)) {
            el.set_scroll_top(0);
        }
    }
    #[cfg(not(feature = "hydrate"))]
    let _ = id;
}

/// `path?query` with one query parameter set (Some) or removed (None).
pub fn with_param(path: &str, search: &str, key: &str, value: Option<&str>) -> String {
    let mut parts: Vec<String> = search
        .trim_start_matches('?')
        .split('&')
        .filter(|p| !p.is_empty() && p.split('=').next() != Some(key))
        .map(str::to_string)
        .collect();
    if let Some(v) = value {
        parts.push(format!("{key}={}", crate::api::enc(v)));
    }
    if parts.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{}", parts.join("&"))
    }
}

pub fn focus(id: &str) {
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::JsCast;
        if let Some(el) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id(id))
            .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
        {
            let _ = el.focus();
        }
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = id;
    }
}

pub fn scroll_into_view(id: &str) {
    #[cfg(feature = "hydrate")]
    {
        if let Some(el) = web_sys::window().and_then(|w| w.document()).and_then(|d| d.get_element_by_id(id)) {
            let opts = web_sys::ScrollIntoViewOptions::new();
            opts.set_block(web_sys::ScrollLogicalPosition::Nearest);
            el.scroll_into_view_with_scroll_into_view_options(&opts);
        }
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = id;
    }
}

/// Whether keyboard focus is in a text field (shortcuts are off there).
pub fn typing_in_field() -> bool {
    #[cfg(feature = "hydrate")]
    {
        web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.active_element())
            .map(|e| {
                let t = e.tag_name().to_lowercase();
                t == "input" || t == "textarea" || t == "select" || e.has_attribute("contenteditable")
            })
            .unwrap_or(false)
    }
    #[cfg(not(feature = "hydrate"))]
    {
        false
    }
}

pub fn set_location(href: &str) {
    #[cfg(feature = "hydrate")]
    {
        if let Some(w) = web_sys::window() {
            let _ = w.location().set_href(href);
        }
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = href;
    }
}

pub fn confirm(msg: &str) -> bool {
    #[cfg(feature = "hydrate")]
    {
        web_sys::window().and_then(|w| w.confirm_with_message(msg).ok()).unwrap_or(false)
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = msg;
        false
    }
}

pub fn presence_text(entries: &[poposta_api_types::PresenceEntry]) -> Option<String> {
    use poposta_api_types::Activity;
    let first = |e: &poposta_api_types::PresenceEntry| e.person.name.split_whitespace().next().unwrap_or(&e.person.name).to_string();
    let replying: Vec<String> = entries.iter().filter(|e| e.activity != Activity::Viewing).map(first).collect();
    if replying.is_empty() {
        return None;
    }
    let names = match replying.len() {
        1 => replying[0].clone(),
        2 => format!("{} and {}", replying[0], replying[1]),
        n => format!("{}, {} and {} others", replying[0], replying[1], n - 2),
    };
    Some(format!("{names} {} replying", if replying.len() == 1 { "is" } else { "are" }))
}

/// Width and height of the browser window.
pub fn viewport() -> (f64, f64) {
    #[cfg(feature = "hydrate")]
    {
        let size = |v: Result<wasm_bindgen::JsValue, wasm_bindgen::JsValue>| v.ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
        web_sys::window().map(|w| (size(w.inner_width()), size(w.inner_height()))).unwrap_or_default()
    }
    #[cfg(not(feature = "hydrate"))]
    {
        (0.0, 0.0)
    }
}

/// Where an element is on the screen.
pub fn frame_of(el: &leptos::web_sys::Element) -> poposta_core::window::Frame {
    #[cfg(feature = "hydrate")]
    {
        let r = el.get_bounding_client_rect();
        poposta_core::window::Frame { x: r.left(), y: r.top(), w: r.width(), h: r.height() }
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = el;
        poposta_core::window::Frame { x: 0.0, y: 0.0, w: 0.0, h: 0.0 }
    }
}

/// What a press in the compose window takes hold of: an edge or corner
/// ("n", "se", …), or the title bar (""). None for everything else, and when
/// the window can't be moved (full screen, phones).
pub fn window_grip(ev: &leptos::ev::PointerEvent) -> Option<String> {
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::JsCast;
        let el = ev.target()?.dyn_into::<web_sys::Element>().ok()?;
        let inside = |sel: &str| el.closest(sel).ok().flatten().is_some();
        if viewport().0 <= 660.0 || inside(".fullscreen") {
            return None;
        }
        if let Some(edge) = el.get_attribute("data-edge") {
            return Some(edge);
        }
        (inside(".compose-head") && !inside("button")).then(String::new)
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = ev;
        None
    }
}

/// Saves a UI preference and applies it to <html data-…> right away.
pub fn set_pref(key: &str, value: &str) {
    #[cfg(feature = "hydrate")]
    {
        if let Some(w) = web_sys::window() {
            if let Ok(Some(st)) = w.local_storage() {
                let _ = st.set_item(&format!("poposta-{key}"), value);
            }
            if key == "theme" || key == "nav" {
                if let Some(el) = w.document().and_then(|d| d.document_element()) {
                    let attr = if key == "theme" { "data-theme" } else { "data-nav" };
                    let _ = el.set_attribute(attr, value);
                }
            }
        }
    }
    #[cfg(not(feature = "hydrate"))]
    let _ = (key, value);
}

pub fn get_pref(key: &str) -> Option<String> {
    #[cfg(feature = "hydrate")]
    {
        web_sys::window()?.local_storage().ok()??.get_item(&format!("poposta-{key}")).ok()?
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = key;
        None
    }
}

/// Plain text (signature templates) to simple HTML.
pub fn text_html(text: &str) -> String {
    poposta_core::display::escape_html(text).replace('\n', "<br>")
}

/// This site's origin, e.g. "https://mail.example.com" (for shareable links).
pub fn origin() -> String {
    #[cfg(feature = "hydrate")]
    {
        if let Some(o) = web_sys::window().and_then(|w| w.location().origin().ok()) {
            return o;
        }
    }
    String::new()
}

/// Attachment types a browser shows by itself (opened in a new tab).
/// Must match what the server serves inline.
pub fn viewable_inline(mime: &str) -> bool {
    let m = mime.to_ascii_lowercase();
    matches!(m.as_str(), "application/pdf" | "text/plain" | "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/avif" | "image/bmp")
        || m.starts_with("audio/")
        || m.starts_with("video/")
}
