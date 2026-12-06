//! Working hours card: the server-wide setting (Admin → Working hours) and
//! a mailbox's own (Admin → Mailboxes → the mailbox), which by default
//! follows the server-wide one. Hours per day of the week, public holidays, extra days
//! off and extra working days, and a copy-paste check with any AI chat.

use crate::api;
use crate::state::ctx;
use crate::util::icon;
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_router::components::A;
use poposta_api_types::{ActionResult, DayHours, HolidayInfo, WorkHours, WorkHoursSource, WorkHoursUpdate};

/// The browser's time zone, e.g. Europe/Budapest.
fn browser_timezone() -> String {
    #[cfg(feature = "hydrate")]
    {
        let f = js_sys::Intl::DateTimeFormat::new(&js_sys::Array::new(), &js_sys::Object::new());
        if let Ok(v) = js_sys::Reflect::get(&f.resolved_options(), &"timeZone".into()) {
            if let Some(s) = v.as_string() {
                return s;
            }
        }
    }
    String::new()
}

const ZONES: &[&str] = &[
    "Europe/Budapest", "Europe/Vienna", "Europe/Berlin", "Europe/Bratislava", "Europe/Prague", "Europe/Warsaw",
    "Europe/Bucharest", "Europe/Belgrade", "Europe/Zagreb", "Europe/Ljubljana", "Europe/London", "Europe/Paris",
    "Europe/Amsterdam", "Europe/Madrid", "Europe/Rome", "America/New_York", "America/Chicago", "America/Los_Angeles", "UTC",
];
pub const COUNTRIES: &[(&str, &str)] = &[
    ("HU", "Hungary"), ("AT", "Austria"), ("DE", "Germany"), ("SK", "Slovakia"), ("CZ", "Czechia"), ("PL", "Poland"),
    ("RO", "Romania"), ("RS", "Serbia"), ("HR", "Croatia"), ("SI", "Slovenia"), ("GB", "United Kingdom"), ("IE", "Ireland"),
    ("FR", "France"), ("NL", "Netherlands"), ("BE", "Belgium"), ("ES", "Spain"), ("IT", "Italy"), ("CH", "Switzerland"),
    ("US", "United States"), ("CA", "Canada"),
];
const DAY_NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const OFF_HEADING: &str = "DAYS OFF";
const WORK_HEADING: &str = "EXTRA WORKING DAYS";
const PUBLIC_MARK: &str = "(public holiday)";

fn country_name(code: &str) -> String {
    COUNTRIES.iter().find(|x| x.0 == code).map(|x| x.1.to_string()).unwrap_or_else(|| code.to_string())
}

/// "Mon–Thu 09:00–17:00, Fri 09:00–14:00"
pub fn week_summary(week: &[DayHours]) -> String {
    let mut parts: Vec<(usize, usize, String)> = Vec::new();
    for (i, d) in week.iter().enumerate() {
        if !d.on {
            continue;
        }
        let hours = format!("{}–{}", d.start, d.end);
        match parts.last_mut() {
            Some((_, last, h)) if *last + 1 == i && *h == hours => *last = i,
            _ => parts.push((i, i, hours)),
        }
    }
    if parts.is_empty() {
        return "no working days".into();
    }
    parts
        .into_iter()
        .map(|(a, b, h)| match b - a {
            0 => format!("{} {h}", DAY_NAMES[a]),
            1 => format!("{}, {} {h}", DAY_NAMES[a], DAY_NAMES[b]),
            _ => format!("{}–{} {h}", DAY_NAMES[a], DAY_NAMES[b]),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// "Mon–Fri 09:00–17:00 · Europe/Budapest · public holidays of Hungary"
pub fn describe(w: &WorkHours) -> String {
    let holidays = match &w.holiday_country {
        Some(c) => format!("public holidays of {}", country_name(c)),
        None => "no public holidays".into(),
    };
    format!("{} · {} · {holidays}", week_summary(&w.week), w.timezone)
}

/// The form as it was opened: (own, time zone, week, country, days off,
/// extra working days, nothing saved yet).
type Snapshot = (bool, String, Vec<DayHours>, String, Vec<HolidayInfo>, Vec<HolidayInfo>, bool);

/// A line that starts with a date, as people and AIs write it
/// ("2026-12-24 Christmas Eve", "- 2026. 12. 24. – Christmas Eve"):
/// the date as YYYY-MM-DD and the rest.
fn split_date(line: &str) -> Option<(String, String)> {
    let t = line.trim().trim_start_matches(['-', '*', '•', '|', ' ', '\t']).trim_start_matches("**");
    let b = t.as_bytes();
    let mut i = 0;
    let mut nums = Vec::new();
    while nums.len() < 3 {
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start || i - start > 4 {
            return None;
        }
        nums.push(t[start..i].parse::<u32>().ok()?);
        if nums.len() < 3 {
            if i >= b.len() || !matches!(b[i], b'-' | b'.' | b'/') {
                return None;
            }
            i += 1;
            while i < b.len() && b[i] == b' ' {
                i += 1;
            }
        }
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
    }
    let (y, m, d) = (nums[0], nums[1], nums[2]);
    if !(1900..=2200).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let rest = t[i..].trim().trim_start_matches("**").trim_start_matches(['-', '–', '—', ':', '|', ' ']).trim().trim_end_matches("**").trim();
    Some((format!("{y:04}-{m:02}-{d:02}"), rest.to_string()))
}

/// What a day in the holiday list is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DayKind {
    /// A public holiday: a day off.
    Public,
    /// A public holiday worked anyway (an extra working day).
    PublicWorked,
    /// An extra day off.
    Off,
    /// An extra working day (e.g. a Saturday).
    Work,
}

/// Every day of the calendar in one list, sorted by date: public holidays,
/// extra days off and extra working days. A public holiday that is also an
/// extra working day is one row.
fn all_days(public: &[HolidayInfo], off: &[HolidayInfo], work: &[HolidayInfo]) -> Vec<(HolidayInfo, DayKind)> {
    let mut out: Vec<(HolidayInfo, DayKind)> = Vec::new();
    for p in public {
        let worked = work.iter().any(|w| w.day == p.day);
        out.push((p.clone(), if worked { DayKind::PublicWorked } else { DayKind::Public }));
    }
    for o in off.iter().filter(|o| !public.iter().any(|p| p.day == o.day)) {
        out.push((o.clone(), DayKind::Off));
    }
    for w in work.iter().filter(|w| !public.iter().any(|p| p.day == w.day)) {
        out.push((w.clone(), DayKind::Work));
    }
    out.sort_by(|a, b| a.0.day.cmp(&b.0.day));
    out
}

/// "Mon" for 2026-12-07 (Sakamoto's method); empty for a bad date.
fn weekday(day: &str) -> &'static str {
    let mut it = day.splitn(3, '-').map(|x| x.parse::<i32>().ok());
    let (Some(Some(mut y)), Some(Some(m)), Some(Some(d))) = (it.next(), it.next(), it.next()) else { return "" };
    if !(1..=12).contains(&m) {
        return "";
    }
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    if m < 3 {
        y -= 1;
    }
    let sunday_first = (y + y / 4 - y / 100 + y / 400 + T[(m - 1) as usize] + d).rem_euclid(7) as usize;
    ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][sunday_first]
}

/// Today in the browser, as YYYY-MM-DD (empty on the server).
fn today() -> String {
    #[cfg(feature = "hydrate")]
    {
        let d = js_sys::Date::new_0();
        return format!("{:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date());
    }
    #[allow(unreachable_code)]
    String::new()
}

/// The text to paste into an AI chat: the instruction and the lists.
fn ai_prompt(country: &str, week: &str, public: &[HolidayInfo], off: &[HolidayInfo], work: &[HolidayInfo], years: &str) -> String {
    let place = if country.is_empty() { "<your country>".to_string() } else { format!("{} ({country})", country_name(country)) };
    let mut days: Vec<(String, String)> = public.iter().map(|h| (h.day.clone(), format!("{} {PUBLIC_MARK}", h.name))).collect();
    for h in off.iter().cloned() {
        if !days.iter().any(|d| d.0 == h.day) {
            days.push((h.day, h.name));
        }
    }
    days.sort();
    let line = |(d, n): &(String, String)| if n.is_empty() { d.clone() } else { format!("{d} {n}") };
    let off_lines: Vec<String> = days.iter().map(line).collect();
    let work_lines: Vec<String> = work.iter().map(|h| line(&(h.day.clone(), h.name.clone()))).collect();
    format!(
        "Check this working days / extra working days list for {place}, {years}. It is the calendar of an office that works \
{week}. List every day off on a working day (public holidays, bridge days given by law or by decree) and every \
Saturday or Sunday that is a working day (for example a Saturday worked in place of a bridge day). Fix it and give it \
back in exactly the same format: the two headings, one date per line as YYYY-MM-DD followed by a short name, nothing \
else.\n\n{OFF_HEADING}\n{}\n\n{WORK_HEADING}\n{}\n",
        off_lines.join("\n"),
        work_lines.join("\n")
    )
}

/// The AI's answer → (extra days off, extra working days). Public holidays
/// already in the calendar are left out of the days off.
fn read_ai_answer(text: &str, public: &[HolidayInfo]) -> Result<(Vec<HolidayInfo>, Vec<HolidayInfo>), String> {
    let mut section = None;
    let (mut off, mut work) = (Vec::new(), Vec::new());
    for line in text.lines() {
        let upper = line.to_uppercase();
        if upper.contains("WORKING DAY") && split_date(line).is_none() {
            section = Some(true);
            continue;
        }
        if upper.contains("DAYS OFF") && split_date(line).is_none() {
            section = Some(false);
            continue;
        }
        let Some((day, mut name)) = split_date(line) else { continue };
        if let Some(n) = name.strip_suffix(PUBLIC_MARK) {
            name = n.trim().to_string();
        }
        match section {
            Some(true) => work.push(HolidayInfo { day, name }),
            Some(false) if !public.iter().any(|p| p.day == day) => off.push(HolidayInfo { day, name }),
            Some(false) => {}
            None => return Err(format!("Dates came before the {OFF_HEADING} / {WORK_HEADING} headings. Paste the whole answer.")),
        }
    }
    if section.is_none() {
        return Err(format!("The {OFF_HEADING} and {WORK_HEADING} headings were not found. Paste the whole answer."));
    }
    off.sort_by(|a, b| a.day.cmp(&b.day));
    off.dedup_by(|a, b| a.day == b.day);
    work.sort_by(|a, b| a.day.cmp(&b.day));
    work.dedup_by(|a, b| a.day == b.day);
    Ok((off, work))
}

/// Working hours of a mailbox (`slug`) or of all mailboxes (no slug).
#[component]
pub fn WorkHoursCard(#[prop(optional)] slug: Option<String>, #[prop(optional)] on_saved: Option<Callback<()>>) -> impl IntoView {
    let ctx = ctx();
    let server = slug.is_none();
    let path = match &slug {
        Some(s) => format!("/inboxes/{}/work-hours", api::enc(s)),
        None => "/work-hours".to_string(),
    };
    let info = RwSignal::new(None::<WorkHours>);
    // The server-wide setting, which a mailbox follows unless it has its own.
    let global = RwSignal::new(None::<WorkHours>);
    let is_admin = Memo::new(move |_| ctx.me.with(|m| m.as_ref().map(|m| m.is_admin).unwrap_or(false)));
    let initial = RwSignal::new(None::<Snapshot>);
    let editing = RwSignal::new(false);
    let reload = RwSignal::new(0u64);
    let busy = RwSignal::new(false);
    let own = RwSignal::new(true);
    let tz = RwSignal::new(String::new());
    let week = RwSignal::new(Vec::<DayHours>::new());
    let country = RwSignal::new(String::new());
    let off = RwSignal::new(Vec::<HolidayInfo>::new());
    let extra = RwSignal::new(Vec::<HolidayInfo>::new());
    // The public holidays of the country picked in the form.
    let public = RwSignal::new(Vec::<HolidayInfo>::new());
    let public_error = RwSignal::new(None::<String>);
    let show_past = RwSignal::new(false);
    let new_day = RwSignal::new(String::new());
    let new_name = RwSignal::new(String::new());
    let new_work = RwSignal::new(false);
    let ai_open = RwSignal::new(false);
    let ai_answer = RwSignal::new(String::new());
    let ai_note = RwSignal::new(None::<Result<String, String>>);
    let path_load = path.clone();
    Effect::new(move |_| {
        let _ = reload.get();
        let p = path_load.clone();
        spawn_local(async move {
            match api::get::<WorkHours>(&p).await {
                Ok(w) => info.set(Some(w)),
                Err(e) => ctx.error(&e),
            }
            if !server {
                if let Ok(g) = api::get::<WorkHours>("/work-hours").await {
                    global.set(Some(g));
                }
            }
        });
    });
    let open_editor = move |_| {
        let Some(w) = info.get_untracked() else { return };
        own.set(server || w.source == WorkHoursSource::Own || !w.server_configured);
        tz.set(if w.timezone.is_empty() { browser_timezone() } else { w.timezone.clone() });
        week.set(w.week.clone());
        let unset = w.source == WorkHoursSource::None;
        country.set(w.holiday_country.clone().unwrap_or_else(|| if unset { "HU".into() } else { String::new() }));
        off.set(w.extra_days_off.clone());
        extra.set(w.extra_work_days.clone());
        public.set(if w.holiday_country.as_deref().unwrap_or("") == country.get_untracked() { w.public_holidays.clone() } else { vec![] });
        public_error.set(None);
        show_past.set(false);
        new_day.set(String::new());
        new_name.set(String::new());
        ai_open.set(false);
        ai_answer.set(String::new());
        ai_note.set(None);
        initial.set(Some((
            own.get_untracked(),
            tz.get_untracked(),
            week.get_untracked(),
            country.get_untracked(),
            off.get_untracked(),
            extra.get_untracked(),
            w.source == WorkHoursSource::None,
        )));
        editing.set(true);
    };
    // Save is offered only when something changed (or nothing is saved yet).
    let dirty = move || {
        initial.with(|i| match i {
            None => false,
            Some((o, t, wk, c, of, ex, fresh)) => {
                let own_now = own.get();
                *fresh
                    || own_now != *o
                    || (own_now
                        && (tz.with(|x| x != t)
                            || week.with(|x| x != wk)
                            || country.with(|x| x != c)
                            || off.with(|x| x != of)
                            || extra.with(|x| x != ex)))
            }
        })
    };
    // What the server-wide setting is, and where to change it.
    let global_line = move || {
        global.get().map(|g| {
            let text = if g.source == WorkHoursSource::None {
                "Not set: every hour counts (wall-clock time).".to_string()
            } else {
                format!("{}.", describe(&g))
            };
            view! {
                <span class="muted small work-global">{text}" "
                    {move || if is_admin.get() {
                        view! { <A href="/admin/work-hours" attr:class="small">"Change for all mailboxes"</A> }.into_any()
                    } else {
                        view! { <span>"Set by a PoPosta admin."</span> }.into_any()
                    }}
                </span>
            }
        })
    };
    let save = {
        let path = path.clone();
        move |mode: WorkHoursSource| {
            let body = WorkHoursUpdate {
                mode,
                timezone: tz.get_untracked(),
                week: week.get_untracked(),
                holiday_country: Some(country.get_untracked()).filter(|c| !c.trim().is_empty()),
                extra_days_off: off.get_untracked(),
                extra_work_days: extra.get_untracked(),
            };
            let p = path.clone();
            busy.set(true);
            spawn_local(async move {
                let r = api::put::<_, ActionResult>(&p, &body).await;
                busy.set(false);
                match r {
                    Ok(r) => {
                        ctx.toast(r.message, None);
                        editing.set(false);
                        reload.update(|n| *n += 1);
                        if let Some(cb) = on_saved {
                            cb.run(());
                        }
                    }
                    Err(e) => ctx.error(&e),
                }
            });
        }
    };
    let years = move || {
        let w = info.get_untracked();
        let y = w.as_ref().and_then(|w| w.public_holidays.first().map(|h| h.day[..4].to_string())).unwrap_or_else(|| "this year".into());
        match y.parse::<i32>() {
            Ok(n) => format!("{n} and {}", n + 1),
            Err(_) => "this year and next year".into(),
        }
    };
    // The public holidays of the country picked in the form (fetched when it changes).
    Effect::new(move |prev: Option<String>| {
        let c = country.get();
        if editing.get() && prev.as_deref().is_some_and(|p| p != c) {
            public.set(vec![]);
            public_error.set(None);
            if !c.is_empty() {
                let cc = c.clone();
                spawn_local(async move {
                    match api::get::<Vec<HolidayInfo>>(&format!("/public-holidays/{}", api::enc(&cc))).await {
                        Ok(list) if country.get_untracked() == cc => public.set(list),
                        Ok(_) => {}
                        Err(e) => public_error.set(Some(e.message)),
                    }
                });
            }
        }
        c
    });
    let public_now = move || public.get_untracked();
    // Adds a day (or replaces the same date) to days off or working days.
    let add_day = move |day: String, name: String, work: bool| {
        let h = HolidayInfo { day: day.clone(), name: name.trim().to_string() };
        off.update(|v| v.retain(|x| x.day != day));
        extra.update(|v| v.retain(|x| x.day != day));
        let list = if work { extra } else { off };
        list.update(|v| {
            v.push(h);
            v.sort_by(|a, b| a.day.cmp(&b.day));
        });
    };
    let remove_day = move |day: String| {
        off.update(|v| v.retain(|x| x.day != day));
        extra.update(|v| v.retain(|x| x.day != day));
    };
    let add_new = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let day = new_day.get_untracked();
        if day.is_empty() {
            return;
        }
        add_day(day, new_name.get_untracked(), new_work.get_untracked());
        new_day.set(String::new());
        new_name.set(String::new());
    };
    let copy_prompt = move |_| {
        let text = ai_prompt(&country.get_untracked(), &week_summary(&week.get_untracked()), &public_now(), &off.get_untracked(), &extra.get_untracked(), &years());
        crate::ui::copy_text(&text);
        ctx.toast("Copied: paste it into ChatGPT or any AI chat", None);
    };
    let apply_answer = move |_| match read_ai_answer(&ai_answer.get_untracked(), &public_now()) {
        Ok((o, x)) => {
            off.set(o.clone());
            extra.set(x.clone());
            ai_note.set(Some(Ok(format!(
                "Filled in {} extra days off and {} extra working days. Check them in the list, then Save.",
                o.len(),
                x.len()
            ))));
            ai_answer.set(String::new());
        }
        Err(e) => ai_note.set(Some(Err(e))),
    };
    let title = if server { "Working hours of all mailboxes" } else { "Working hours" };
    view! {
        <section class="card">
            <div class="card-head">
                <h2>{title}</h2>
                {move || info.get().filter(|w| w.can_edit).map(|w| (!editing.get()).then(|| view! {
                    <button class="icon-text" on:click=open_editor><i inner_html=icon("pen")></i>
                        {if w.source == WorkHoursSource::None { "Set working hours" } else { "Change" }}</button>
                }))}
            </div>
            {move || info.get().map(|w| {
                if editing.get() {
                    let save_own = save.clone();
                    let save_follow = save.clone();
                    let save_off = save.clone();
                    let server_set = w.server_configured;
                    return view! {
                        <div class="work-form">
                            {(!server).then(|| view! {
                                <div class="work-mode" role="radiogroup" aria-label="Working hours of this mailbox">
                                    <label class="radio-line"><input type="radio" name="work-mode" prop:checked=move || !own.get() on:change=move |_| own.set(false)/>
                                        <span>{if server_set { "Use the working hours of all mailboxes" } else { "Use the working hours of all mailboxes (not set yet)" }}
                                            <br/>{global_line}</span></label>
                                    <label class="radio-line"><input type="radio" name="work-mode" prop:checked=move || own.get() on:change=move |_| own.set(true)/>
                                        <span>"Own working hours for this mailbox"</span></label>
                                </div>
                            })}
                            <Show when=move || own.get()>
                                <table class="work-week">
                                    <thead><tr><th>"Day"</th><th>"From"</th><th>"To"</th></tr></thead>
                                    <tbody>
                                        {(0..7usize).map(|i| {
                                            let on = move || week.with(|w| w.get(i).map(|d| d.on).unwrap_or(false));
                                            view! {
                                                <tr class:off=move || !on()>
                                                    <td><label class="check-inline">
                                                        <input type="checkbox" prop:checked=on
                                                            on:change=move |ev| { let v = event_target_checked(&ev); week.update(|w| if let Some(d) = w.get_mut(i) { d.on = v; }); }/>
                                                        {DAY_NAMES[i]}
                                                    </label></td>
                                                    <td><input type="time" disabled=move || !on() aria-label=format!("{} from", DAY_NAMES[i])
                                                        prop:value=move || week.with(|w| w.get(i).map(|d| d.start.clone()).unwrap_or_default())
                                                        on:input=move |ev| { let v = event_target_value(&ev); week.update(|w| if let Some(d) = w.get_mut(i) { d.start = v; }); }/></td>
                                                    <td><input type="time" disabled=move || !on() aria-label=format!("{} to", DAY_NAMES[i])
                                                        prop:value=move || week.with(|w| w.get(i).map(|d| d.end.clone()).unwrap_or_default())
                                                        on:input=move |ev| { let v = event_target_value(&ev); week.update(|w| if let Some(d) = w.get_mut(i) { d.end = v; }); }/></td>
                                                </tr>
                                            }
                                        }).collect_view()}
                                    </tbody>
                                </table>
                                <div class="work-row">
                                    <label class="grow">"Time zone"<input list="work-zones" prop:value=move || tz.get() on:input=move |ev| tz.set(event_target_value(&ev)) placeholder="Europe/Budapest"/></label>
                                    <datalist id="work-zones">{ZONES.iter().map(|z| view! { <option value=*z></option> }).collect_view()}</datalist>
                                    <label class="grow">"Public holidays of"
                                        <select prop:value=move || country.get() on:change=move |ev| country.set(event_target_value(&ev))>
                                            <option value="">"None"</option>
                                            {COUNTRIES.iter().map(|(c, n)| view! { <option value=*c>{format!("{n} ({c})")}</option> }).collect_view()}
                                        </select>
                                    </label>
                                </div>
                                <div class="holiday-editor">
                                    <h3>"Holidays and special days"</h3>
                                    <p class="muted small">"Public holidays come from the country above. Add bridge days and company holidays as days off, and Saturdays worked as working days."</p>
                                    {move || public_error.get().map(|e| view! { <p class="warning-text small">{e}</p> })}
                                    {move || {
                                        let today = today();
                                        let days = all_days(&public.get(), &off.get(), &extra.get());
                                        let past = days.iter().filter(|(h, _)| !today.is_empty() && h.day < today).count();
                                        let shown: Vec<_> = days.into_iter().filter(|(h, _)| show_past.get() || today.is_empty() || h.day >= today).collect();
                                        view! {
                                            {(past > 0).then(|| view! {
                                                <button class="link small" on:click=move |_| show_past.update(|s| *s = !*s)>
                                                    {move || if show_past.get() { "Hide past days".to_string() } else { format!("Show {past} past days") }}</button>
                                            })}
                                            {if shown.is_empty() {
                                                view! { <p class="muted small">"No holidays or special days yet."</p> }.into_any()
                                            } else {
                                                view! {
                                                    <ul class="holiday-list">
                                                        {shown.into_iter().map(|(h, kind)| {
                                                            let is_past = !today.is_empty() && h.day < today;
                                                            let (tag, tag_class) = match kind {
                                                                DayKind::Public => ("Public holiday", "public"),
                                                                DayKind::PublicWorked => ("Worked (public holiday)", "work"),
                                                                DayKind::Off => ("Day off", "off"),
                                                                DayKind::Work => ("Working day", "work"),
                                                            };
                                                            let day = h.day.clone();
                                                            let name = h.name.clone();
                                                            let action = match kind {
                                                                DayKind::Public => view! {
                                                                    <button class="link small" title="Count this public holiday as a working day"
                                                                        on:click=move |_| add_day(day.clone(), name.clone(), true)>"Work this day"</button>
                                                                }.into_any(),
                                                                DayKind::PublicWorked => view! {
                                                                    <button class="link small" title="Back to a day off" on:click=move |_| remove_day(day.clone())>"Day off again"</button>
                                                                }.into_any(),
                                                                _ => view! {
                                                                    <button class="icon" aria-label="Remove" data-tip="Remove" on:click=move |_| remove_day(day.clone())><i inner_html=icon("close")></i></button>
                                                                }.into_any(),
                                                            };
                                                            view! {
                                                                <li class="holiday-row" class:past=is_past>
                                                                    <span class="holiday-date">{h.day.clone()}<small>{weekday(&h.day)}</small></span>
                                                                    <span class="holiday-name">{if h.name.is_empty() { "—".to_string() } else { h.name.clone() }}</span>
                                                                    <span class=format!("day-tag {tag_class}")>{tag}</span>
                                                                    <span class="holiday-action">{action}</span>
                                                                </li>
                                                            }
                                                        }).collect_view()}
                                                    </ul>
                                                }.into_any()
                                            }}
                                        }
                                    }}
                                    <form class="holiday-add" on:submit=add_new>
                                        <input type="date" required=true aria-label="Date" prop:value=move || new_day.get() on:input=move |ev| new_day.set(event_target_value(&ev))/>
                                        <input class="grow" placeholder="Name, e.g. Christmas Eve" aria-label="Name" maxlength="120"
                                            prop:value=move || new_name.get() on:input=move |ev| new_name.set(event_target_value(&ev))/>
                                        <select aria-label="Kind" on:change=move |ev| new_work.set(event_target_value(&ev) == "work")>
                                            <option value="off" selected=move || !new_work.get()>"Day off"</option>
                                            <option value="work" selected=move || new_work.get()>"Working day"</option>
                                        </select>
                                        <button class="icon-text" type="submit" disabled=move || new_day.with(|d| d.is_empty())><i inner_html=icon("plus")></i>"Add"</button>
                                    </form>
                                </div>
                                <div class="work-ai">
                                    <button class="link small" on:click=move |_| ai_open.update(|o| *o = !*o)>
                                        <i inner_html=icon("help")></i>"Check the days with ChatGPT or another AI"</button>
                                    <Show when=move || ai_open.get()>
                                        <ol class="work-ai-steps">
                                            <li>"Pick the country above, then "
                                                <button class="icon-text small" on:click=copy_prompt><i inner_html=icon("copy")></i>"Copy the question"</button>
                                                " and paste it into an AI chat. It lists the public holidays and the days above."</li>
                                            <li>"Paste the whole answer here and apply it. Nothing is saved until you press Save."
                                                <textarea rows="5" placeholder=format!("{OFF_HEADING}\n2026-12-24 Christmas Eve\n\n{WORK_HEADING}\n2026-12-12 Saturday working day")
                                                    prop:value=move || ai_answer.get() on:input=move |ev| ai_answer.set(event_target_value(&ev))></textarea>
                                                <button class="small" disabled=move || ai_answer.with(|a| a.trim().is_empty()) on:click=apply_answer>"Apply the answer"</button>
                                            </li>
                                        </ol>
                                        {move || ai_note.get().map(|n| match n {
                                            Ok(t) => view! { <p class="ok-text small">{t}</p> }.into_any(),
                                            Err(t) => view! { <p class="warning-text small">{t}</p> }.into_any(),
                                        })}
                                    </Show>
                                </div>
                            </Show>
                            <div class="work-actions">
                                <button class="primary" disabled=move || busy.get() || !dirty() on:click=move |_| {
                                    if own.get_untracked() { save_own(WorkHoursSource::Own) } else { save_follow(WorkHoursSource::Server) }
                                }>"Save"</button>
                                <button on:click=move |_| editing.set(false)>"Cancel"</button>
                                {(server && w.source != WorkHoursSource::None).then(|| view! {
                                    <button class="link" on:click=move |_| save_off(WorkHoursSource::None)>"Turn off (wall-clock time only)"</button>
                                })}
                            </div>
                        </div>
                    }.into_any();
                }
                if w.source == WorkHoursSource::None {
                    let text = if server {
                        "Not set: mailboxes without their own working hours count every hour, nights and weekends included."
                    } else {
                        "Not set: response times count every hour, nights and weekends included."
                    };
                    return view! { <p class="muted">{text}
                        {(!w.can_edit).then_some(if server { " A PoPosta admin can set them." } else { " A Manager of this mailbox can set them." })}</p>
                        {server.then(|| view! { <p class="muted small">"A mailbox can also have its own, on its page under Mailboxes."</p> })}
                    }.into_any();
                }
                let source = match (server, w.source) {
                    (true, _) => view! { <p class="muted small">"Used by every mailbox that has no working hours of its own. A mailbox can have its own on its page under Mailboxes."</p> }.into_any(),
                    (false, WorkHoursSource::Server) => view! { <p class="muted small">"Follows the working hours of all mailboxes. "
                        {move || if is_admin.get() {
                            view! { <A href="/admin/work-hours">"Change for all mailboxes"</A> }.into_any()
                        } else {
                            view! { <span>"Set by a PoPosta admin."</span> }.into_any()
                        }}</p> }.into_any(),
                    _ => view! { <p class="muted small">"This mailbox's own working hours."</p>
                        <p class="muted small">"All mailboxes: "{global_line}</p> }.into_any(),
                };
                let holidays = match &w.holiday_country {
                    Some(c) => format!("Public holidays of {}", country_name(c)),
                    None => "No public holidays".into(),
                };
                view! {
                    {source}
                    <p>{week_summary(&w.week)}" · "{w.timezone.clone()}" · "{holidays}</p>
                    {w.holiday_error.clone().map(|e| view! { <p class="warning-text">{e}</p> })}
                    {(!w.upcoming_holidays.is_empty()).then(|| view! {
                        <p class="muted small">"Next days off:"</p>
                        <ul class="chips">{w.upcoming_holidays.iter().map(|h| view! {
                            <li class="chip" title=h.name.clone()>{format!("{} · {}", h.day, h.name)}</li>
                        }).collect_view()}</ul>
                    })}
                    {(!w.upcoming_work_days.is_empty()).then(|| view! {
                        <p class="muted small">"Extra working days:"</p>
                        <ul class="chips">{w.upcoming_work_days.iter().map(|h| view! {
                            <li class="chip work-day" title=h.name.clone()>{format!("{} · {}", h.day, h.name)}</li>
                        }).collect_view()}</ul>
                    })}
                }.into_any()
            })}
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(day: &str, name: &str) -> HolidayInfo {
        HolidayInfo { day: day.into(), name: name.into() }
    }

    #[test]
    fn dates_in_lines() {
        assert_eq!(split_date("2026-12-24 Christmas Eve"), Some(("2026-12-24".into(), "Christmas Eve".into())));
        assert_eq!(split_date("- 2026. 12. 24. – Szenteste"), Some(("2026-12-24".into(), "Szenteste".into())));
        assert_eq!(split_date("* **2026-01-02** — bridge day"), Some(("2026-01-02".into(), "bridge day".into())));
        assert_eq!(split_date("2026/1/2"), Some(("2026-01-02".into(), String::new())));
        assert_eq!(split_date("DAYS OFF"), None);
        assert_eq!(split_date("12-24"), None);
    }

    #[test]
    fn ai_round_trip() {
        let public = vec![h("2026-12-25", "Christmas Day")];
        let q = ai_prompt("HU", "Mon–Fri 09:00–17:00", &public, &[h("2026-12-24", "Christmas Eve")], &[h("2026-12-12", "Saturday")], "2026 and 2027");
        assert!(q.contains("Hungary (HU)"));
        assert!(q.contains("DAYS OFF\n2026-12-24 Christmas Eve\n2026-12-25 Christmas Day (public holiday)\n"));
        assert!(q.contains("EXTRA WORKING DAYS\n2026-12-12 Saturday\n"));
        let answer = "Here is the fixed list:\n\n```\nDAYS OFF\n2026-12-24 Christmas Eve\n2026-12-25 Christmas Day (public holiday)\n2027-01-02 Bridge day\n\nEXTRA WORKING DAYS\n2026-12-12 Saturday working day\n```";
        let (off, work) = read_ai_answer(answer, &public).unwrap();
        assert_eq!(off, vec![h("2026-12-24", "Christmas Eve"), h("2027-01-02", "Bridge day")]);
        assert_eq!(work, vec![h("2026-12-12", "Saturday working day")]);
        assert!(read_ai_answer("2026-12-24", &public).is_err());
    }

    #[test]
    fn day_list() {
        assert_eq!(weekday("2026-12-07"), "Mon");
        assert_eq!(weekday("2024-02-29"), "Thu");
        assert_eq!(weekday("2027-01-01"), "Fri");
        assert_eq!(weekday("nope"), "");
        let public = vec![h("2026-12-25", "Christmas Day"), h("2026-12-26", "Boxing Day")];
        let off = vec![h("2026-12-24", "Christmas Eve")];
        let work = vec![h("2026-12-26", ""), h("2026-12-12", "Saturday")];
        let kinds: Vec<(String, DayKind)> = all_days(&public, &off, &work).into_iter().map(|(h, k)| (h.day, k)).collect();
        assert_eq!(
            kinds,
            vec![
                ("2026-12-12".into(), DayKind::Work),
                ("2026-12-24".into(), DayKind::Off),
                ("2026-12-25".into(), DayKind::Public),
                ("2026-12-26".into(), DayKind::PublicWorked),
            ]
        );
    }

    #[test]
    fn summary() {
        let mut w: Vec<DayHours> = (1..=7).map(|d| DayHours { day: d, on: d <= 5, start: "09:00".into(), end: "17:00".into() }).collect();
        assert_eq!(week_summary(&w), "Mon–Fri 09:00–17:00");
        w[4].end = "14:00".into();
        assert_eq!(week_summary(&w), "Mon–Thu 09:00–17:00, Fri 09:00–14:00");
    }
}
