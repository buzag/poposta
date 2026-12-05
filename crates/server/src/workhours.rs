//! Working hours per mailbox: days, hours, time zone, national public
//! holidays (from Nager.Date, cached per country and year) and the
//! mailbox's own days off and extra working days. Response times in the
//! statistics are counted in working time when this is set.

use crate::access;
use crate::auth::CurrentUser;
use crate::error::{ApiResult, AppError};
use crate::AppState;
use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use poposta_api_types::{ActionResult, HolidayInfo, Role, WorkHours, WorkHoursUpdate};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

pub struct WorkCfg {
    pub tz: Tz,
    pub days: Vec<i32>,
    pub start: i32,
    pub end: i32,
    pub off: HashSet<NaiveDate>,
    pub extra_work: HashSet<NaiveDate>,
}

impl WorkCfg {
    pub fn is_workday(&self, d: NaiveDate) -> bool {
        if self.extra_work.contains(&d) {
            return true;
        }
        !self.off.contains(&d) && self.days.contains(&(d.weekday().number_from_monday() as i32))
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
            if self.is_workday(d) {
                if let (Some(s), Some(e)) = (self.at(d, self.start), self.at(d, self.end)) {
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

type Row = (String, Vec<i32>, i32, i32, Option<String>, Vec<NaiveDate>, Vec<NaiveDate>);

async fn row(db: &sqlx::PgPool, inbox: Uuid) -> ApiResult<Option<Row>> {
    Ok(sqlx::query_as(
        "SELECT timezone, days, start_minute, end_minute, holiday_country, extra_days_off, extra_work_days
         FROM work_hours WHERE inbox_id = $1",
    )
    .bind(inbox)
    .fetch_optional(db)
    .await?)
}

/// The mailbox's working hours with holidays for `years`, if set.
pub async fn load(db: &sqlx::PgPool, inbox: Uuid, years: std::ops::RangeInclusive<i32>) -> ApiResult<Option<WorkCfg>> {
    let Some((tz, days, start, end, country, off, extra)) = row(db, inbox).await? else { return Ok(None) };
    let Ok(tz) = tz.parse::<Tz>() else { return Ok(None) };
    let mut off: HashSet<NaiveDate> = off.into_iter().collect();
    if let Some(c) = country {
        for y in years.clone() {
            if let Err(e) = ensure_year(db, &c, y).await {
                tracing::warn!(country = %c, year = y, error = %e, "public holidays not available");
            }
        }
        let days: Vec<(NaiveDate,)> = sqlx::query_as(
            "SELECT day FROM public_holidays WHERE country = $1 AND extract(year FROM day)::int BETWEEN $2 AND $3",
        )
        .bind(&c)
        .bind(*years.start())
        .bind(*years.end())
        .fetch_all(db)
        .await?;
        off.extend(days.into_iter().map(|(d,)| d));
    }
    Ok(Some(WorkCfg { tz, days, start, end, off, extra_work: extra.into_iter().collect() }))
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

fn parse_dates(list: &[String]) -> ApiResult<Vec<NaiveDate>> {
    let mut out = Vec::new();
    for s in list.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let d = NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| AppError::BadRequest(format!("{s} is not a date like 2026-12-24")))?;
        if !out.contains(&d) {
            out.push(d);
        }
    }
    out.sort();
    if out.len() > 400 {
        return Err(AppError::BadRequest("Too many dates".into()));
    }
    Ok(out)
}

/// GET /api/v1/inboxes/{inbox}/work-hours
pub async fn get(State(s): State<AppState>, user: CurrentUser, Path(inbox): Path<String>) -> ApiResult<Json<WorkHours>> {
    let (inbox, role) = access::require(&s.db, &user, &inbox, Role::Viewer).await?;
    let can_edit = role >= Role::Manager || user.is_admin;
    let Some((tz, days, start, end, country, off, extra)) = row(&s.db, inbox.id).await? else {
        return Ok(Json(WorkHours {
            configured: false,
            timezone: String::new(),
            days: vec![1, 2, 3, 4, 5],
            start: "09:00".into(),
            end: "17:00".into(),
            holiday_country: None,
            extra_days_off: vec![],
            extra_work_days: vec![],
            upcoming_holidays: vec![],
            holiday_error: None,
            can_edit,
        }));
    };
    // The next public holidays and days off, to check the calendar is right.
    let today = tz.parse::<Tz>().map(|t| Utc::now().with_timezone(&t).date_naive()).unwrap_or_else(|_| Utc::now().date_naive());
    let mut upcoming: Vec<(NaiveDate, String)> = off.iter().filter(|d| **d >= today).map(|d| (*d, "Day off for this mailbox".to_string())).collect();
    let mut holiday_error = None;
    if let Some(c) = &country {
        for y in [today.year(), today.year() + 1] {
            if let Err(e) = ensure_year(&s.db, c, y).await {
                holiday_error = Some(format!("Public holidays could not be loaded: {e}"));
            }
        }
        let rows: Vec<(NaiveDate, String)> =
            sqlx::query_as("SELECT day, name FROM public_holidays WHERE country = $1 AND day >= $2 ORDER BY day LIMIT 12")
                .bind(c)
                .bind(today)
                .fetch_all(&s.db)
                .await?;
        upcoming.extend(rows);
    }
    upcoming.sort();
    upcoming.dedup_by_key(|x| x.0);
    let names: HashMap<NaiveDate, String> = upcoming.iter().cloned().take(10).collect();
    let mut upcoming_holidays: Vec<HolidayInfo> = names.into_iter().map(|(d, n)| HolidayInfo { day: d.format("%Y-%m-%d").to_string(), name: n }).collect();
    upcoming_holidays.sort_by(|a, b| a.day.cmp(&b.day));
    Ok(Json(WorkHours {
        configured: true,
        timezone: tz,
        days: days.into_iter().map(|d| d as u8).collect(),
        start: hhmm(start),
        end: hhmm(end),
        holiday_country: country,
        extra_days_off: off.iter().map(|d| d.format("%Y-%m-%d").to_string()).collect(),
        extra_work_days: extra.iter().map(|d| d.format("%Y-%m-%d").to_string()).collect(),
        upcoming_holidays,
        holiday_error,
        can_edit,
    }))
}

/// PUT /api/v1/inboxes/{inbox}/work-hours — Managers and PoPosta admins.
pub async fn put(State(s): State<AppState>, user: CurrentUser, Path(inbox): Path<String>, Json(req): Json<WorkHoursUpdate>) -> ApiResult<Json<ActionResult>> {
    let (inbox, role) = access::require(&s.db, &user, &inbox, Role::Viewer).await?;
    if role < Role::Manager && !user.is_admin {
        return Err(AppError::Forbidden("Only Managers can change working hours".into()));
    }
    if !req.enabled {
        sqlx::query("DELETE FROM work_hours WHERE inbox_id = $1").bind(inbox.id).execute(&s.db).await?;
        crate::admin::audit(&s.db, Some(user.id), Some(inbox.id), "workhours.cleared", None, None, "web").await?;
        return Ok(Json(ActionResult { undo_token: None, message: "Working hours turned off: response times are wall-clock time".into() }));
    }
    let tz = req.timezone.trim();
    if tz.parse::<Tz>().is_err() {
        return Err(AppError::BadRequest(format!("Unknown time zone \"{tz}\". Use a name like Europe/Budapest")));
    }
    let mut days: Vec<i32> = req.days.iter().map(|d| *d as i32).filter(|d| (1..=7).contains(d)).collect();
    days.sort();
    days.dedup();
    if days.is_empty() {
        return Err(AppError::BadRequest("Pick at least one working day".into()));
    }
    let (Some(start), Some(end)) = (parse_hhmm(&req.start), parse_hhmm(&req.end)) else {
        return Err(AppError::BadRequest("Enter times like 09:00 and 17:00".into()));
    };
    if end <= start {
        return Err(AppError::BadRequest("The working day must end after it starts".into()));
    }
    let country = req.holiday_country.as_deref().map(|c| c.trim().to_uppercase()).filter(|c| !c.is_empty());
    if let Some(c) = &country {
        if c.len() != 2 || !c.chars().all(|x| x.is_ascii_alphabetic()) {
            return Err(AppError::BadRequest("Enter a two-letter country code such as HU".into()));
        }
        // Check the code now, so a typo isn't saved.
        ensure_year(&s.db, c, Utc::now().year()).await.map_err(AppError::BadRequest)?;
    }
    let off = parse_dates(&req.extra_days_off)?;
    let extra = parse_dates(&req.extra_work_days)?;
    sqlx::query(
        "INSERT INTO work_hours (inbox_id, timezone, days, start_minute, end_minute, holiday_country, extra_days_off, extra_work_days, updated_by, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, now())
         ON CONFLICT (inbox_id) DO UPDATE SET timezone = EXCLUDED.timezone, days = EXCLUDED.days, start_minute = EXCLUDED.start_minute,
            end_minute = EXCLUDED.end_minute, holiday_country = EXCLUDED.holiday_country, extra_days_off = EXCLUDED.extra_days_off,
            extra_work_days = EXCLUDED.extra_work_days, updated_by = EXCLUDED.updated_by, updated_at = now()",
    )
    .bind(inbox.id)
    .bind(tz)
    .bind(&days)
    .bind(start)
    .bind(end)
    .bind(&country)
    .bind(&off)
    .bind(&extra)
    .bind(user.id)
    .execute(&s.db)
    .await?;
    crate::admin::audit(&s.db, Some(user.id), Some(inbox.id), "workhours.changed", None, Some(&format!("{tz} {}–{}", hhmm(start), hhmm(end))), "web").await?;
    Ok(Json(ActionResult { undo_token: None, message: "Working hours saved".into() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> WorkCfg {
        WorkCfg {
            tz: "Europe/Budapest".parse().unwrap(),
            days: vec![1, 2, 3, 4, 5],
            start: 9 * 60,
            end: 17 * 60,
            off: [NaiveDate::from_ymd_opt(2026, 12, 25).unwrap()].into_iter().collect(),
            extra_work: [NaiveDate::from_ymd_opt(2026, 12, 12).unwrap()].into_iter().collect(),
        }
    }

    fn utc(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn working_time() {
        let c = cfg();
        // Friday 17:00 Budapest (16:00 UTC) to Monday 09:00 = 0 working seconds.
        assert_eq!(c.working_secs(utc("2026-12-04T16:00:00Z"), utc("2026-12-07T08:00:00Z")), 0);
        // Friday 16:00 to Monday 10:00 Budapest = 2 hours.
        assert_eq!(c.working_secs(utc("2026-12-04T15:00:00Z"), utc("2026-12-07T09:00:00Z")), 2 * 3600);
        // A message at night counts from 09:00.
        assert_eq!(c.working_secs(utc("2026-12-08T01:00:00Z"), utc("2026-12-08T08:30:00Z")), 30 * 60);
        // Christmas Day is off; Saturday 12 December is a working day.
        assert_eq!(c.working_secs(utc("2026-12-25T08:00:00Z"), utc("2026-12-25T15:00:00Z")), 0);
        assert_eq!(c.working_secs(utc("2026-12-12T08:00:00Z"), utc("2026-12-12T09:00:00Z")), 3600);
        // Summer time: 09:00 Budapest is 07:00 UTC.
        assert_eq!(c.working_secs(utc("2026-07-01T07:00:00Z"), utc("2026-07-01T08:00:00Z")), 3600);
    }

    #[test]
    fn times() {
        assert_eq!(parse_hhmm("09:00"), Some(540));
        assert_eq!(parse_hhmm("24:00"), Some(1440));
        assert_eq!(parse_hhmm("24:30"), None);
        assert_eq!(hhmm(1020), "17:00");
    }
}
