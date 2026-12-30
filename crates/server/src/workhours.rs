//! Working hours: one server-wide setting that every mailbox follows, and a
//! mailbox's own setting where it differs. Hours per day of the week, time
//! zone, national public holidays (from Nager.Date, cached per country and
//! year), extra days off and extra working days. Response times in the
//! statistics are counted in working time when hours are set.

use crate::access;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use poposta_api_types::{ActionResult, DayHours, HolidayInfo, Role, WorkHours, WorkHoursSource, WorkHoursUpdate};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// Working hours as used for counting.
pub struct WorkCfg {
    pub tz: Tz,
    /// Monday … Sunday: start and end minute, None on days off.
    pub hours: [Option<(i32, i32)>; 7],
    pub off: HashSet<NaiveDate>,
    pub extra_work: HashSet<NaiveDate>,
}

impl WorkCfg {
    /// The working hours of a day. An extra working day that is normally off
    /// (a Saturday) has the hours of the first working day of the week.
    fn span(&self, d: NaiveDate) -> Option<(i32, i32)> {
        let own = self.hours[d.weekday().num_days_from_monday() as usize];
        if self.extra_work.contains(&d) {
            return own.or_else(|| self.hours.iter().flatten().next().copied());
        }
        if self.off.contains(&d) {
            return None;
        }
        own
    }

    /// The length of a working day (the longest of the week), in seconds.
    pub fn day_secs(&self) -> i64 {
        self.hours.iter().flatten().map(|(start, end)| (end - start) as i64 * 60).max().unwrap_or(0)
    }

    /// `minute` minutes after local midnight of `d`, as UTC (DST-safe).
    fn at(&self, d: NaiveDate, minute: i32) -> Option<DateTime<Utc>> {
        let local = d.and_hms_opt(0, 0, 0)? + Duration::minutes(minute as i64);
        let t = self.tz.from_local_datetime(&local);
        t.earliest()
            .or_else(|| self.tz.from_local_datetime(&(local + Duration::hours(1))).earliest())
            .map(|t| t.with_timezone(&Utc))
    }

    /// Working seconds between two moments.
    pub fn working_secs(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> i64 {
        if to <= from {
            return 0;
        }
        let mut d = from.with_timezone(&self.tz).date_naive();
        let last = to.with_timezone(&self.tz).date_naive();
        let mut total = 0;
        let mut n = 0;
        while d <= last && n < 800 {
            if let Some((start, end)) = self.span(d) {
                if let (Some(s), Some(e)) = (self.at(d, start), self.at(d, end)) {
                    let (lo, hi) = (s.max(from), e.min(to));
                    if hi > lo {
                        total += (hi - lo).num_seconds();
                    }
                }
            }
            d = match d.succ_opt() {
                Some(x) => x,
                None => break,
            };
            n += 1;
        }
        total
    }
}

/// A stored setting: server-wide or one mailbox's.
#[derive(Clone, Debug, PartialEq)]
struct Settings {
    tz: String,
    days: Vec<i32>,
    /// 14 numbers: start and end minute, Monday … Sunday.
    hours: Vec<i32>,
    country: Option<String>,
    off: Vec<NaiveDate>,
    extra: Vec<NaiveDate>,
    notes: BTreeMap<String, String>,
}

impl Settings {
    fn span(&self, day: usize) -> (i32, i32) {
        (self.hours.get(day * 2).copied().unwrap_or(540), self.hours.get(day * 2 + 1).copied().unwrap_or(1020))
    }

    fn cfg(&self, holidays: impl IntoIterator<Item = NaiveDate>) -> Option<WorkCfg> {
        let tz = self.tz.parse::<Tz>().ok()?;
        let mut hours = [None; 7];
        for (i, h) in hours.iter_mut().enumerate() {
            if self.days.contains(&(i as i32 + 1)) {
                *h = Some(self.span(i));
            }
        }
        let mut off: HashSet<NaiveDate> = self.off.iter().copied().collect();
        off.extend(holidays);
        Some(WorkCfg { tz, hours, off, extra_work: self.extra.iter().copied().collect() })
    }

    fn note(&self, d: &NaiveDate) -> String {
        self.notes.get(&d.format("%Y-%m-%d").to_string()).cloned().unwrap_or_default()
    }
}

type Row = (String, Vec<i32>, Vec<i32>, Option<String>, Vec<NaiveDate>, Vec<NaiveDate>, serde_json::Value);

/// The server-wide setting (`None`) or a mailbox's own.
async fn read(db: &sqlx::PgPool, inbox: Option<Uuid>) -> ApiResult<Option<Settings>> {
    const COLS: &str = "timezone, days, hours, holiday_country, extra_days_off, extra_work_days, day_notes";
    let row: Option<Row> = match inbox {
        Some(id) => sqlx::query_as(&format!("SELECT {COLS} FROM work_hours WHERE inbox_id = $1")).bind(id).fetch_optional(db).await?,
        None => sqlx::query_as(&format!("SELECT {COLS} FROM work_hours_global")).fetch_optional(db).await?,
    };
    Ok(row.map(|(tz, days, hours, country, off, extra, notes)| Settings {
        tz,
        days,
        hours,
        country,
        off,
        extra,
        notes: serde_json::from_value(notes).unwrap_or_default(),
    }))
}

/// A mailbox's working hours and where they come from.
async fn effective(db: &sqlx::PgPool, inbox: Uuid) -> ApiResult<(Option<Settings>, WorkHoursSource)> {
    if let Some(own) = read(db, Some(inbox)).await? {
        return Ok((Some(own), WorkHoursSource::Own));
    }
    Ok(match read(db, None).await? {
        Some(g) => (Some(g), WorkHoursSource::Server),
        None => (None, WorkHoursSource::None),
    })
}

/// The mailbox's working hours (its own or the server-wide ones) with
/// holidays for `years`, if set.
pub async fn load(db: &sqlx::PgPool, inbox: Uuid, years: std::ops::RangeInclusive<i32>) -> ApiResult<Option<WorkCfg>> {
    let (Some(set), _) = effective(db, inbox).await? else { return Ok(None) };
    let mut holidays = Vec::new();
    if let Some(c) = &set.country {
        for y in years.clone() {
            if let Err(e) = ensure_year(db, c, y).await {
                tracing::warn!(country = %c, year = y, error = %e, "public holidays not available");
            }
        }
        let days: Vec<(NaiveDate,)> = sqlx::query_as(
            "SELECT day FROM public_holidays WHERE country = $1 AND extract(year FROM day)::int BETWEEN $2 AND $3",
        )
        .bind(c)
        .bind(*years.start())
        .bind(*years.end())
        .fetch_all(db)
        .await?;
        holidays.extend(days.into_iter().map(|(d,)| d));
    }
    Ok(set.cfg(holidays))
}

/// Fetches a country's national public holidays for a year once.
async fn ensure_year(db: &sqlx::PgPool, country: &str, year: i32) -> Result<(), String> {
    let have: Option<(i32,)> = sqlx::query_as("SELECT year FROM public_holiday_years WHERE country = $1 AND year = $2")
        .bind(country)
        .bind(year)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?;
    if have.is_some() || year > Utc::now().year() + 1 {
        return Ok(());
    }
    let list = fetch(country, year).await?;
    let mut tx = db.begin().await.map_err(|e| e.to_string())?;
    for (day, name) in list {
        sqlx::query("INSERT INTO public_holidays (country, day, name) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING")
            .bind(country)
            .bind(day)
            .bind(name)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    sqlx::query("INSERT INTO public_holiday_years (country, year) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(country)
        .bind(year)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())
}

/// National (not regional) public holidays from Nager.Date. Only the
/// country code and the year are sent.
async fn fetch(country: &str, year: i32) -> Result<Vec<(NaiveDate, String)>, String> {
    let url = format!("https://date.nager.at/api/v3/PublicHolidays/{year}/{country}");
    let resp = reqwest::Client::new()
        .get(&url)
        .header("User-Agent", "PoPosta")
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND || resp.status() == reqwest::StatusCode::NO_CONTENT {
        return Err(format!("no holiday calendar for country code {country}"));
    }
    let list: Vec<serde_json::Value> = resp.error_for_status().map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
    Ok(list
        .into_iter()
        .filter(|h| h["global"].as_bool().unwrap_or(true))
        .filter(|h| h["types"].as_array().is_none_or(|t| t.iter().any(|x| x == "Public")))
        .filter_map(|h| {
            let day = NaiveDate::parse_from_str(h["date"].as_str()?, "%Y-%m-%d").ok()?;
            let name = h["name"].as_str().unwrap_or("");
            let local = h["localName"].as_str().unwrap_or("");
            let shown = if local.is_empty() || local == name { name.to_string() } else { format!("{local} ({name})") };
            Some((day, shown))
        })
        .collect())
}

fn hhmm(m: i32) -> String {
    format!("{:02}:{:02}", m / 60, m % 60)
}

fn parse_hhmm(s: &str) -> Option<i32> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (i32, i32) = (h.parse().ok()?, m.parse().ok()?);
    ((0..=24).contains(&h) && (0..60).contains(&m) && h * 60 + m <= 1440).then_some(h * 60 + m)
}


/// A date as people write it: 2026-12-24, 2026.12.24., 2026/12/24.
fn parse_day(s: &str) -> Option<NaiveDate> {
    let t = s.trim().trim_end_matches('.');
    ["%Y-%m-%d", "%Y.%m.%d", "%Y. %m. %d", "%Y/%m/%d"].iter().find_map(|f| NaiveDate::parse_from_str(t, f).ok())
}

/// Dates with notes, sorted, without repeats.
fn parse_days(list: &[HolidayInfo], notes: &mut BTreeMap<String, String>) -> ApiResult<Vec<NaiveDate>> {
    let mut out = Vec::new();
    for h in list.iter().filter(|h| !h.day.trim().is_empty()) {
        let d = parse_day(&h.day).ok_or_else(|| AppError::BadRequest(format!("{} is not a date like 2026-12-24", h.day.trim())))?;
        if !out.contains(&d) {
            out.push(d);
        }
        let note: String = h.name.trim().chars().take(120).collect();
        if !note.is_empty() {
            notes.insert(d.format("%Y-%m-%d").to_string(), note);
        }
    }
    out.sort();
    if out.len() > 400 {
        return Err(AppError::BadRequest("Too many dates".into()));
    }
    Ok(out)
}

fn ymd(d: &NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

fn default_week() -> Vec<DayHours> {
    (1..=7).map(|d| DayHours { day: d, on: d <= 5, start: "09:00".into(), end: "17:00".into() }).collect()
}

/// The setting as the API shows it, with the holidays to check it against.
async fn view(db: &sqlx::PgPool, set: Option<Settings>, source: WorkHoursSource, server_configured: bool, can_edit: bool) -> ApiResult<WorkHours> {
    let Some(set) = set else {
        return Ok(WorkHours {
            source,
            server_configured,
            timezone: String::new(),
            week: default_week(),
            holiday_country: None,
            extra_days_off: vec![],
            extra_work_days: vec![],
            upcoming_holidays: vec![],
            upcoming_work_days: vec![],
            public_holidays: vec![],
            holiday_error: None,
            can_edit,
        });
    };
    let today = set.tz.parse::<Tz>().map(|t| Utc::now().with_timezone(&t).date_naive()).unwrap_or_else(|_| Utc::now().date_naive());
    let mut public: Vec<(NaiveDate, String)> = Vec::new();
    let mut holiday_error = None;
    if let Some(c) = &set.country {
        for y in [today.year(), today.year() + 1] {
            if let Err(e) = ensure_year(db, c, y).await {
                holiday_error = Some(format!("Public holidays could not be loaded: {e}"));
            }
        }
        public = sqlx::query_as("SELECT day, name FROM public_holidays WHERE country = $1 AND extract(year FROM day)::int BETWEEN $2 AND $3 ORDER BY day")
            .bind(c)
            .bind(today.year())
            .bind(today.year() + 1)
            .fetch_all(db)
            .await?;
    }
    // The next days off: the mailbox's own first where both fall on one day.
    let mut upcoming: Vec<(NaiveDate, String)> = set
        .off
        .iter()
        .filter(|d| **d >= today)
        .map(|d| (*d, Some(set.note(d)).filter(|n| !n.is_empty()).unwrap_or_else(|| "Day off".into())))
        .collect();
    upcoming.extend(public.iter().filter(|(d, _)| *d >= today).cloned());
    upcoming.sort_by_key(|x| x.0);
    upcoming.dedup_by_key(|x| x.0);
    upcoming.retain(|(d, _)| !set.extra.contains(d));
    upcoming.truncate(10);
    let info = |(d, n): (NaiveDate, String)| HolidayInfo { day: ymd(&d), name: n };
    let week = (0..7)
        .map(|i| {
            let (start, end) = set.span(i);
            DayHours { day: i as u8 + 1, on: set.days.contains(&(i as i32 + 1)), start: hhmm(start), end: hhmm(end) }
        })
        .collect();
    Ok(WorkHours {
        source,
        server_configured,
        week,
        holiday_country: set.country.clone(),
        extra_days_off: set.off.iter().map(|d| HolidayInfo { day: ymd(d), name: set.note(d) }).collect(),
        extra_work_days: set.extra.iter().map(|d| HolidayInfo { day: ymd(d), name: set.note(d) }).collect(),
        upcoming_holidays: upcoming.into_iter().map(info).collect(),
        upcoming_work_days: set
            .extra
            .iter()
            .filter(|d| **d >= today)
            .take(10)
            .map(|d| HolidayInfo { day: ymd(d), name: Some(set.note(d)).filter(|n| !n.is_empty()).unwrap_or_else(|| "Working day".into()) })
            .collect(),
        public_holidays: public.into_iter().map(info).collect(),
        holiday_error,
        can_edit,
        timezone: set.tz,
    })
}

/// Checks an update and turns it into a setting.
async fn validate(db: &sqlx::PgPool, req: &WorkHoursUpdate) -> ApiResult<Settings> {
    let tz = req.timezone.trim();
    if tz.parse::<Tz>().is_err() {
        return Err(AppError::BadRequest(format!("Unknown time zone \"{tz}\". Use a name like Europe/Budapest")));
    }
    let mut days = Vec::new();
    let mut hours = Vec::new();
    for i in 1..=7u8 {
        let d = req.week.iter().find(|d| d.day == i);
        let name = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"][i as usize - 1];
        let (start, end) = match d {
            Some(d) if d.on => {
                let (Some(s), Some(e)) = (parse_hhmm(&d.start), parse_hhmm(&d.end)) else {
                    return Err(AppError::BadRequest(format!("{name}: enter times like 09:00 and 17:00")));
                };
                if e <= s {
                    return Err(AppError::BadRequest(format!("{name}: the working day must end after it starts")));
                }
                days.push(i as i32);
                (s, e)
            }
            // Days off keep their hours, so ticking them again brings them back.
            Some(d) => (parse_hhmm(&d.start).unwrap_or(540), parse_hhmm(&d.end).unwrap_or(1020)),
            None => (540, 1020),
        };
        hours.extend([start, end]);
    }
    if days.is_empty() {
        return Err(AppError::BadRequest("Pick at least one working day".into()));
    }
    let country = req.holiday_country.as_deref().map(|c| c.trim().to_uppercase()).filter(|c| !c.is_empty());
    if let Some(c) = &country {
        if c.len() != 2 || !c.chars().all(|x| x.is_ascii_alphabetic()) {
            return Err(AppError::BadRequest("Enter a two-letter country code such as HU".into()));
        }
        // Check the code now, so a typo isn't saved.
        ensure_year(db, c, Utc::now().year()).await.map_err(AppError::BadRequest)?;
    }
    let mut notes = BTreeMap::new();
    let off = parse_days(&req.extra_days_off, &mut notes)?;
    let extra = parse_days(&req.extra_work_days, &mut notes)?;
    if let Some(d) = off.iter().find(|d| extra.contains(d)) {
        return Err(AppError::BadRequest(format!("{} is both a day off and a working day", ymd(d))));
    }
    Ok(Settings { tz: tz.to_string(), days, hours, country, off, extra, notes })
}

async fn save(db: &sqlx::PgPool, inbox: Option<Uuid>, set: &Settings, by: Uuid) -> ApiResult<()> {
    let notes = serde_json::to_value(&set.notes).unwrap_or_default();
    let sql = match inbox {
        Some(_) => "INSERT INTO work_hours (inbox_id, timezone, days, hours, holiday_country, extra_days_off, extra_work_days, day_notes, updated_by, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, now())
             ON CONFLICT (inbox_id) DO UPDATE SET timezone = EXCLUDED.timezone, days = EXCLUDED.days, hours = EXCLUDED.hours,
                holiday_country = EXCLUDED.holiday_country, extra_days_off = EXCLUDED.extra_days_off, extra_work_days = EXCLUDED.extra_work_days,
                day_notes = EXCLUDED.day_notes, updated_by = EXCLUDED.updated_by, updated_at = now()",
        None => "INSERT INTO work_hours_global (id, timezone, days, hours, holiday_country, extra_days_off, extra_work_days, day_notes, updated_by, updated_at)
             VALUES (true, $2, $3, $4, $5, $6, $7, $8, $9, now())
             ON CONFLICT (id) DO UPDATE SET timezone = EXCLUDED.timezone, days = EXCLUDED.days, hours = EXCLUDED.hours,
                holiday_country = EXCLUDED.holiday_country, extra_days_off = EXCLUDED.extra_days_off, extra_work_days = EXCLUDED.extra_work_days,
                day_notes = EXCLUDED.day_notes, updated_by = EXCLUDED.updated_by, updated_at = now()",
    };
    sqlx::query(sql)
        .bind(inbox)
        .bind(&set.tz)
        .bind(&set.days)
        .bind(&set.hours)
        .bind(&set.country)
        .bind(&set.off)
        .bind(&set.extra)
        .bind(notes)
        .bind(by)
        .execute(db)
        .await?;
    Ok(())
}

fn describe(set: &Settings) -> String {
    let names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let days: Vec<String> = set
        .days
        .iter()
        .map(|d| {
            let (s, e) = set.span(*d as usize - 1);
            format!("{} {}–{}", names[*d as usize - 1], hhmm(s), hhmm(e))
        })
        .collect();
    format!("{} {}", set.tz, days.join(", "))
}

/// GET /api/v1/public-holidays/{country} — a country's national public
/// holidays this year and next, for the working-hours editor.
pub async fn public_holidays(State(s): State<AppState>, _user: CurrentUser, Path(country): Path<String>) -> ApiResult<Json<Vec<HolidayInfo>>> {
    let c = country.trim().to_uppercase();
    if c.len() != 2 || !c.chars().all(|x| x.is_ascii_alphabetic()) {
        return Err(AppError::BadRequest("Enter a two-letter country code such as HU".into()));
    }
    let year = Utc::now().year();
    for y in [year, year + 1] {
        ensure_year(&s.db, &c, y).await.map_err(|e| AppError::BadRequest(format!("Public holidays could not be loaded: {e}")))?;
    }
    let rows: Vec<(NaiveDate, String)> =
        sqlx::query_as("SELECT day, name FROM public_holidays WHERE country = $1 AND extract(year FROM day)::int BETWEEN $2 AND $3 ORDER BY day")
            .bind(&c)
            .bind(year)
            .bind(year + 1)
            .fetch_all(&s.db)
            .await?;
    Ok(Json(rows.into_iter().map(|(d, name)| HolidayInfo { day: ymd(&d), name }).collect()))
}

/// GET /api/v1/work-hours — the server-wide setting.
pub async fn get_server(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<WorkHours>> {
    let set = read(&s.db, None).await?;
    let source = if set.is_some() { WorkHoursSource::Server } else { WorkHoursSource::None };
    let configured = set.is_some();
    Ok(Json(view(&s.db, set, source, configured, user.is_admin).await?))
}

/// PUT /api/v1/work-hours — PoPosta admins.
pub async fn put_server(State(s): State<AppState>, user: CurrentUser, Json(req): Json<WorkHoursUpdate>) -> ApiResult<Json<ActionResult>> {
    if !user.is_admin {
        return Err(AppError::Forbidden("Only PoPosta admins can change the working hours of all mailboxes".into()));
    }
    if req.mode != WorkHoursSource::Own && req.mode != WorkHoursSource::Server {
        sqlx::query("DELETE FROM work_hours_global").execute(&s.db).await?;
        crate::admin::audit(&s.db, Some(user.id), None, "workhours.server_cleared", None, None, "web").await?;
        return Ok(Json(ActionResult {
            undo_token: None,
            message: "Server-wide working hours turned off: mailboxes without their own count wall-clock time".into(),
        }));
    }
    let set = validate(&s.db, &req).await?;
    save(&s.db, None, &set, user.id).await?;
    crate::admin::audit(&s.db, Some(user.id), None, "workhours.server_changed", None, Some(&describe(&set)), "web").await?;
    Ok(Json(ActionResult { undo_token: None, message: "Working hours of all mailboxes saved".into() }))
}

/// GET /api/v1/inboxes/{inbox}/work-hours — what the mailbox uses.
pub async fn get(State(s): State<AppState>, user: CurrentUser, Path(inbox): Path<String>) -> ApiResult<Json<WorkHours>> {
    let (inbox, role) = access::require(&s.db, &user, &inbox, Role::Viewer).await?;
    let can_edit = role >= Role::Manager || user.is_admin;
    let (set, source) = effective(&s.db, inbox.id).await?;
    let server_configured = source == WorkHoursSource::Server || read(&s.db, None).await?.is_some();
    Ok(Json(view(&s.db, set, source, server_configured, can_edit).await?))
}

/// PUT /api/v1/inboxes/{inbox}/work-hours — Managers and PoPosta admins.
pub async fn put(State(s): State<AppState>, user: CurrentUser, Path(inbox): Path<String>, Json(req): Json<WorkHoursUpdate>) -> ApiResult<Json<ActionResult>> {
    let (inbox, role) = access::require(&s.db, &user, &inbox, Role::Viewer).await?;
    if role < Role::Manager && !user.is_admin {
        return Err(AppError::Forbidden("Only Managers can change working hours".into()));
    }
    if req.mode != WorkHoursSource::Own {
        sqlx::query("DELETE FROM work_hours WHERE inbox_id = $1").bind(inbox.id).execute(&s.db).await?;
        crate::admin::audit(&s.db, Some(user.id), Some(inbox.id), "workhours.follow_server", None, None, "web").await?;
        let msg = if read(&s.db, None).await?.is_some() {
            "This mailbox now uses the working hours of all mailboxes"
        } else {
            "Own working hours removed: no server-wide hours are set, so response times are wall-clock time"
        };
        return Ok(Json(ActionResult { undo_token: None, message: msg.into() }));
    }
    let set = validate(&s.db, &req).await?;
    save(&s.db, Some(inbox.id), &set, user.id).await?;
    crate::admin::audit(&s.db, Some(user.id), Some(inbox.id), "workhours.changed", None, Some(&describe(&set)), "web").await?;
    Ok(Json(ActionResult { undo_token: None, message: "Working hours of this mailbox saved".into() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> WorkCfg {
        let d = |m, day| NaiveDate::from_ymd_opt(2026, m, day).unwrap();
        let set = Settings {
            tz: "Europe/Budapest".into(),
            days: vec![1, 2, 3, 4, 5],
            // Friday 09:00–14:00, the other days 09:00–17:00.
            hours: vec![540, 1020, 540, 1020, 540, 1020, 540, 1020, 540, 840, 540, 1020, 540, 1020],
            country: None,
            off: vec![d(12, 25)],
            extra: vec![d(12, 12)],
            notes: BTreeMap::new(),
        };
        set.cfg([]).unwrap()
    }

    fn utc(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn working_time() {
        let c = cfg();
        // Friday 14:00 Budapest (13:00 UTC) to Monday 09:00 = 0 working seconds.
        assert_eq!(c.working_secs(utc("2026-12-04T13:00:00Z"), utc("2026-12-07T08:00:00Z")), 0);
        // Friday 13:00 to Monday 10:00 Budapest = 2 hours.
        assert_eq!(c.working_secs(utc("2026-12-04T12:00:00Z"), utc("2026-12-07T09:00:00Z")), 2 * 3600);
        // A message at night counts from 09:00.
        assert_eq!(c.working_secs(utc("2026-12-08T01:00:00Z"), utc("2026-12-08T08:30:00Z")), 30 * 60);
        // Christmas Day is off; Saturday 12 December is a working day with Monday's hours.
        assert_eq!(c.working_secs(utc("2026-12-25T08:00:00Z"), utc("2026-12-25T15:00:00Z")), 0);
        assert_eq!(c.working_secs(utc("2026-12-12T08:00:00Z"), utc("2026-12-12T17:00:00Z")), 8 * 3600);
        // Summer time: 09:00 Budapest is 07:00 UTC.
        assert_eq!(c.working_secs(utc("2026-07-01T07:00:00Z"), utc("2026-07-01T08:00:00Z")), 3600);
    }

    #[test]
    fn times_and_days() {
        assert_eq!(parse_hhmm("09:00"), Some(540));
        assert_eq!(parse_hhmm("24:00"), Some(1440));
        assert_eq!(parse_hhmm("24:30"), None);
        assert_eq!(hhmm(1020), "17:00");
        let d = NaiveDate::from_ymd_opt(2026, 12, 24);
        assert_eq!(parse_day("2026-12-24"), d);
        assert_eq!(parse_day("2026.12.24."), d);
        assert_eq!(parse_day(" 2026/12/24 "), d);
        assert_eq!(parse_day("24 Dec"), None);
        let mut notes = BTreeMap::new();
        let list = vec![
            HolidayInfo { day: "2026.12.24.".into(), name: "Christmas Eve".into() },
            HolidayInfo { day: "2026-12-24".into(), name: String::new() },
            HolidayInfo { day: "2026-01-02".into(), name: String::new() },
        ];
        let days = parse_days(&list, &mut notes).unwrap();
        assert_eq!(days.len(), 2);
        assert_eq!(notes.get("2026-12-24").map(String::as_str), Some("Christmas Eve"));
    }
}
