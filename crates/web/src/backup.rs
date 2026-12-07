//! Admin → Backup: a status line with "Back up now", where backups go (the
//! S3 server, with a connection test), when they run, the recent backups,
//! and folded away: what is in a backup and how to restore one.

use crate::api;
use crate::state::ctx;
use crate::util::{self, icon};
use leptos::prelude::*;
use leptos::task::spawn_local;
use poposta_api_types::{backup_mode, ActionResult, BackupOverview, BackupSettings, BackupSettingsUpdate};

const MODES: [(&str, &str, &str); 3] = [
    (backup_mode::INCREMENTAL, "Incremental (recommended)", "A small daily file with the databases; each mail file is uploaded once and kept while a backup needs it."),
    (backup_mode::COPIES, "Full copies", "Each backup is one complete file with all mail. Simple to restore, but large."),
    (backup_mode::SINGLE, "One file, overwritten", "poposta-latest.sql.gz, replaced every time. Keep the history with the S3 server's versioning."),
];

fn mode_name(m: &str) -> &'static str {
    MODES.iter().find(|x| x.0 == m).map(|x| x.1).unwrap_or("Incremental (recommended)")
}

#[component]
pub fn BackupPage() -> impl IntoView {
    let ctx = ctx();
    let info = RwSignal::new(None::<BackupOverview>);
    let reload = RwSignal::new(0u64);
    let busy = RwSignal::new(false);
    // The two cards are edited and saved separately.
    let edit_s3 = RwSignal::new(false);
    let edit_plan = RwSignal::new(false);
    let endpoint = RwSignal::new(String::new());
    let region = RwSignal::new(String::new());
    let bucket = RwSignal::new(String::new());
    let prefix = RwSignal::new("poposta".to_string());
    let access = RwSignal::new(String::new());
    let secret = RwSignal::new(String::new());
    let secret_set = RwSignal::new(false);
    let path_style = RwSignal::new(true);
    let enabled = RwSignal::new(true);
    let time = RwSignal::new("03:00".to_string());
    let tz = RwSignal::new("Europe/Budapest".to_string());
    let keep = RwSignal::new("14".to_string());
    let mode = RwSignal::new(backup_mode::INCREMENTAL.to_string());
    // The connection test runs on its own: Save stays usable meanwhile, and
    // the result stays in the card (a toast is easy to miss).
    let testing = RwSignal::new(false);
    let test_result = RwSignal::new(None::<(bool, String)>);

    let load_s3 = move |s: &BackupSettings| {
        endpoint.set(s.endpoint.clone());
        region.set(s.region.clone());
        bucket.set(s.bucket.clone());
        prefix.set(s.prefix.clone());
        access.set(s.access_key.clone());
        secret.set(String::new());
        secret_set.set(s.secret_set);
        path_style.set(s.path_style);
    };
    let load_plan = move |s: &BackupSettings| {
        enabled.set(s.enabled);
        time.set(s.time.clone());
        tz.set(s.timezone.clone());
        keep.set(s.keep_last.to_string());
        mode.set(s.mode.clone());
    };
    Effect::new(move |_| {
        let _ = reload.get();
        spawn_local(async move {
            match api::get::<BackupOverview>("/admin/backup").await {
                Ok(o) => {
                    match &o.settings {
                        Some(s) => {
                            if !edit_s3.get_untracked() {
                                load_s3(s);
                            }
                            if !edit_plan.get_untracked() {
                                load_plan(s);
                            }
                        }
                        None => edit_s3.set(true),
                    }
                    // While a backup runs, look again in a few seconds.
                    if o.runs.first().is_some_and(|r| r.status == "running") {
                        util::after(4000, move || reload.update(|n| *n += 1));
                    }
                    info.set(Some(o));
                }
                Err(e) => ctx.error(&e),
            }
        });
    });
    let body = move || BackupSettingsUpdate {
        enabled: enabled.get_untracked(),
        endpoint: endpoint.get_untracked(),
        region: region.get_untracked(),
        bucket: bucket.get_untracked(),
        prefix: prefix.get_untracked(),
        access_key: access.get_untracked(),
        secret_key: secret.get_untracked(),
        path_style: path_style.get_untracked(),
        time: time.get_untracked(),
        timezone: tz.get_untracked(),
        keep_last: keep.get_untracked().trim().parse().unwrap_or(0),
        mode: mode.get_untracked(),
    };
    // Saving one card must not save half-edited values of the other: put the
    // other card back to what is stored first.
    let save = move |s3: bool| {
        if let Some(saved) = info.with_untracked(|i| i.as_ref().and_then(|i| i.settings.clone())) {
            if s3 && edit_plan.get_untracked() {
                load_plan(&saved);
                edit_plan.set(false);
            }
            if !s3 && edit_s3.get_untracked() {
                load_s3(&saved);
                edit_s3.set(false);
            }
        }
        let b = body();
        busy.set(true);
        spawn_local(async move {
            let r = api::put::<_, ActionResult>("/admin/backup", &b).await;
            busy.set(false);
            match r {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    if s3 { edit_s3.set(false) } else { edit_plan.set(false) }
                    secret.set(String::new());
                    reload.update(|n| *n += 1);
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let cancel = move |s3: bool| {
        if let Some(saved) = info.with_untracked(|i| i.as_ref().and_then(|i| i.settings.clone())) {
            if s3 { load_s3(&saved); edit_s3.set(false) } else { load_plan(&saved); edit_plan.set(false) }
        }
        test_result.set(None);
    };
    // Tests what is in the form (the stored secret when none is typed).
    let test = move |_| {
        let b = body();
        testing.set(true);
        test_result.set(None);
        spawn_local(async move {
            let r = api::post::<_, ActionResult>("/admin/backup/test", &b).await;
            testing.set(false);
            test_result.set(Some(match r {
                Ok(r) => (true, r.message),
                Err(e) => (false, e.message),
            }));
        });
    };
    let run_now = move |_| {
        busy.set(true);
        spawn_local(async move {
            let r = api::post::<_, ActionResult>("/admin/backup/run", &()).await;
            busy.set(false);
            match r {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    reload.update(|n| *n += 1);
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let field = move |label: &'static str, sig: RwSignal<String>, placeholder: &'static str| {
        view! {
            <label class="grow">{label}
                <input prop:value=move || sig.get() on:input=move |ev| sig.set(event_target_value(&ev)) placeholder=placeholder/>
            </label>
        }
    };
    let change = move |sig: RwSignal<bool>| {
        view! {
            <Show when=move || !sig.get()>
                <button class="icon-text" on:click=move |_| { test_result.set(None); sig.set(true) }><i inner_html=icon("pen")></i>"Change"</button>
            </Show>
        }
    };
    let test_line = move || {
        if testing.get() {
            Some(view! { <p class="muted small">"Testing: PoPosta writes, lists and deletes a small file (at most 30 seconds)."</p> }.into_any())
        } else {
            test_result.get().map(|(ok, m)| view! { <p class=if ok { "ok-text small" } else { "warning-text" }>{if ok { "✓ " } else { "✗ " }}{m}</p> }.into_any())
        }
    };
    let test_button = move || view! {
        <button class="icon-text" disabled=move || testing.get() on:click=test>{move || if testing.get() { "Testing…" } else { "Test the connection" }}</button>
    };

    view! {
        <div class="admin-body backup-page">
            <div class="page-head"><h1>"Backup"</h1>
                {move || info.with(|i| i.as_ref().map(|o| {
                    let ready = o.settings.is_some() && o.tools_error.is_none();
                    let running = o.runs.first().is_some_and(|r| r.status == "running");
                    let hint = if o.settings.is_none() { "Set up the S3 storage first" } else if running { "A backup is running" } else { "Back up to S3 now" };
                    view! {
                        <button class="primary" title=hint disabled=move || busy.get() || !ready || running on:click=run_now>
                            <i inner_html=icon("refresh")></i>{if running { "Backing up…" } else { "Back up now" }}</button>
                    }
                }))}
            </div>
            {move || info.get().map(|o| {
                let last = o.runs.first().cloned();
                let has = o.settings.is_some();
                view! {
                {o.tools_error.clone().map(|e| view! {
                    <section class="card"><p class="warning-text"><b>"Backups can't run here: "</b>{e}</p></section>
                })}
                {(!o.mail_included).then(|| view! {
                    <section class="card"><p class="warning-text"><b>"The mail itself is not in the backup."</b>" Stalwart keeps it outside the database (RocksDB in /data/stalwart): back up the whole /data volume too, with the container stopped."</p></section>
                })}
                <section class="card">
                    <table class="kv"><tbody>
                        <tr><th>"Last backup"</th><td>{match &last {
                            None => view! { <span class="muted">"None yet"</span> }.into_any(),
                            Some(r) => view! {
                                <span class=match r.status.as_str() { "failed" => "warning-text", "ok" => "ok-text", _ => "" }>
                                    {match r.status.as_str() { "ok" => "Done", "running" => "Running…", _ => "Failed" }}</span>
                                " · "{util::full_time(r.started_at)}
                                {r.size_bytes.map(|b| format!(" · {}", util::human_size(b)))}
                                {r.error.clone().map(|e| view! { <div class="small warning-text">{e}</div> })}
                            }.into_any(),
                        }}</td></tr>
                        <tr><th>"Next automatic backup"</th><td>{match (&o.settings, o.next_run) {
                            (None, _) => "Not set up: add the S3 storage below".to_string(),
                            (Some(s), _) if !s.enabled => "Off".to_string(),
                            (_, Some(t)) => util::full_time(t),
                            _ => "—".to_string(),
                        }}</td></tr>
                        <tr><th>"Size now"</th><td>{o.databases.iter().map(|d| format!("{} {}", d.name, util::human_size(d.size_bytes))).collect::<Vec<_>>().join(", ")}
                            <span class="muted">" (before compression)"</span></td></tr>
                    </tbody></table>
                </section>

                <section class="card">
                    <div class="card-head"><h2>"Storage"</h2>{change(edit_s3)}</div>
                    <p class="muted small">"Any S3-compatible server: MinIO, Garage, Ceph, Backblaze B2, Wasabi, Hetzner, Amazon S3… Use a private bucket: backups are not encrypted."</p>
                    <Show when=move || edit_s3.get() fallback=move || view! {
                        <table class="kv"><tbody>
                            <tr><th>"S3 address"</th><td>{move || endpoint.get()}</td></tr>
                            <tr><th>"Bucket and folder"</th><td>{move || format!("{} / {}", bucket.get(), prefix.get())}</td></tr>
                            <tr><th>"Access key"</th><td class="mono">{move || access.get()}</td></tr>
                        </tbody></table>
                        <div class="work-actions">{test_button()}</div>
                        {test_line}
                    }>
                        <div class="work-form">
                            <div class="work-row">
                                {field("S3 address", endpoint, "https://s3.example.com")}
                                {field("Region (if asked)", region, "us-east-1")}
                            </div>
                            <div class="work-row">
                                {field("Bucket", bucket, "my-backups")}
                                {field("Folder in the bucket", prefix, "poposta")}
                            </div>
                            <div class="work-row">
                                {field("Access key", access, "")}
                                <label class="grow">"Secret key"
                                    <input type="password" autocomplete="new-password" prop:value=move || secret.get() on:input=move |ev| secret.set(event_target_value(&ev))
                                        placeholder=move || if secret_set.get() { "unchanged" } else { "" }/>
                                </label>
                            </div>
                            <label class="check-inline"><input type="checkbox" prop:checked=move || path_style.get() on:change=move |ev| path_style.set(event_target_checked(&ev))/>
                                "Bucket name in the path"<small class="muted">"(MinIO, Garage, most self-hosted; untick for Amazon S3)"</small></label>
                            <div class="work-actions">
                                <button class="primary" disabled=move || busy.get() on:click=move |_| save(true)>"Save"</button>
                                {test_button()}
                                {has.then(|| view! { <button on:click=move |_| cancel(true)>"Cancel"</button> })}
                            </div>
                            {test_line}
                        </div>
                    </Show>
                </section>

                <section class="card">
                    <div class="card-head"><h2>"Schedule"</h2>{has.then(|| change(edit_plan))}</div>
                    {if !has {
                        view! { <p class="muted">"Save the storage first. Then a backup runs every day at 03:00; change it here."</p> }.into_any()
                    } else {
                        view! {
                            <Show when=move || edit_plan.get() fallback=move || view! {
                                <table class="kv"><tbody>
                                    <tr><th>"Automatic"</th><td>{move || if enabled.get() { format!("Every day at {} ({})", time.get(), tz.get()) } else { "Off: only by hand".to_string() }}</td></tr>
                                    <tr><th>"Kept"</th><td>{move || {
                                        let m = mode.get();
                                        if m == backup_mode::SINGLE { mode_name(&m).to_string() } else { format!("{}, the last {}", mode_name(&m), keep.get()) }
                                    }}</td></tr>
                                </tbody></table>
                            }>
                                <div class="work-form">
                                    <label class="check-inline"><input type="checkbox" prop:checked=move || enabled.get() on:change=move |ev| enabled.set(event_target_checked(&ev))/>
                                        "Back up automatically every day"</label>
                                    <div class="work-row">
                                        <label>"At"<input type="time" prop:value=move || time.get() on:input=move |ev| time.set(event_target_value(&ev))/></label>
                                        {field("Time zone", tz, "Europe/Budapest")}
                                    </div>
                                    <fieldset class="backup-modes">
                                        <legend>"How backups are kept"</legend>
                                        {MODES.into_iter().map(|(value, label, hint)| view! {
                                            <label class="backup-mode">
                                                <input type="radio" name="backup-mode" prop:checked=move || mode.get() == value on:change=move |_| mode.set(value.to_string())/>
                                                <span><b>{label}</b><small class="muted">{hint}</small></span>
                                            </label>
                                        }).collect_view()}
                                    </fieldset>
                                    <Show when=move || mode.get() != backup_mode::SINGLE>
                                        <div class="work-row"><label>"Keep the last"<span class="keep-input"><input type="number" min="1" max="1000" class="narrow" prop:value=move || keep.get() on:input=move |ev| keep.set(event_target_value(&ev))/><small class="muted">"backups"</small></span></label></div>
                                    </Show>
                                    <div class="work-actions">
                                        <button class="primary" disabled=move || busy.get() on:click=move |_| save(false)>"Save"</button>
                                        <button on:click=move |_| cancel(false)>"Cancel"</button>
                                    </div>
                                </div>
                            </Show>
                        }.into_any()
                    }}
                </section>

                <section class="card">
                    <h2>"Recent backups"</h2>
                    {if o.runs.is_empty() {
                        view! { <p class="muted">"No backups yet."</p> }.into_any()
                    } else {
                        view! {
                            <div class="table-scroll"><table class="stats-table backup-runs">
                                <thead><tr><th>"Started"</th><th>"How"</th><th>"Result"</th><th class="num">"Size"</th><th>"File"</th></tr></thead>
                                <tbody>{o.runs.iter().map(|r| {
                                    let took = r.finished_at.map(|f| format!(" ({} s)", (f - r.started_at) / 1000)).unwrap_or_default();
                                    view! {
                                        <tr>
                                            <td>{util::full_time(r.started_at)}</td>
                                            <td>{if r.trigger == "schedule" { "automatic" } else { "by hand" }}</td>
                                            <td class=match r.status.as_str() { "failed" => "warning-text", "ok" => "ok-text", _ => "" }>
                                                {match r.status.as_str() { "ok" => format!("done{took}"), "running" => "running…".into(), _ => "failed".into() }}
                                                {r.error.clone().map(|e| view! { <div class="small">{e}</div> })}
                                                {r.note.clone().map(|n| view! { <div class="small muted">{n}</div> })}
                                            </td>
                                            <td class="num">{r.size_bytes.map(util::human_size).unwrap_or_default()}</td>
                                            <td class="mono small">{r.location.clone().unwrap_or_default()}</td>
                                        </tr>
                                    }
                                }).collect_view()}</tbody>
                            </table></div>
                        }.into_any()
                    }}
                </section>

                <details class="card stats-help">
                    <summary><i inner_html=icon("help")></i>"What is in a backup, and what isn't"</summary>
                    <div class="help-body">
                        <ul class="backup-list">
                            <li><b>"PoPosta"</b>": users, mailboxes, roles, labels, notes, drafts, signatures, the address book, bots, statistics, the audit log and all settings."</li>
                            {o.mail_included.then(|| view! { <li><b>"Stalwart"</b>": all mail with attachments, mail accounts, domains, DKIM keys, spam filter training and its settings."</li> })}
                        </ul>
                        <p><b>"Not in the backup, keep these yourself:"</b></p>
                        <ul class="backup-list">
                            <li>"The environment files (deploy/dev/poposta.env, stalwart-admin.env): the passwords and secrets. Keep a copy in a password manager."</li>
                            <li>"DNS records (MX, SPF, DKIM, DMARC) and reverse DNS: at your domain and hosting providers."</li>
                            <li>"The firewall and server set-up (deploy/firewall)."</li>
                        </ul>
                    </div>
                </details>
                <details class="card stats-help">
                        <summary><i inner_html=icon("help")></i>"How to restore a backup"</summary>
                        <div class="help-body">
                            <p>"Restoring replaces everything in the database server with the backup: mail and settings since the backup are lost. On a new server, set it up first as on the old one (the deploy/dev folder, the same environment files, docker compose)."</p>
                            <ol class="backup-steps">
                                <li>"Download the SQL file from the S3 bucket (the S3 provider's web page, or any S3 tool): "<code>"poposta-2026-12-06-030000.sql.gz"</code>" (or "<code>"poposta-latest.sql.gz"</code>" with \"One file, overwritten\")."</li>
                                <li>"Stop PoPosta and the mail server, keep the database running:"<pre>"docker rm -f poposta-app\ncd ~/poposta/deploy/dev && docker compose stop stalwart\ndocker compose up -d postgres"</pre></li>
                                <li>"Load the SQL file (it drops and recreates the databases; errors about the role \"poposta\" already existing are harmless):"<pre>"gunzip -c poposta-2026-12-06-030000.sql.gz | docker exec -i poposta-postgres-1 psql -U poposta -d postgres"</pre></li>
                                <li><b>"Incremental backups only:"</b>" put the mail files back. PoPosta downloads the ones this backup lists from the same bucket (give the backup's date-time, or nothing for the newest; running it again continues where it stopped):"
                                    <pre>"cd ~/poposta/deploy/dev && docker run --rm --network host --env-file poposta.env \\\n  -v poposta-target:/work/target poposta-builder \\\n  /work/target/release/poposta-server restore-mail-files 2026-12-06-030000"</pre></li>
                                <li>"Start the mail server and PoPosta again:"<pre>"docker compose start stalwart\n./run.sh release"</pre></li>
                                <li>"On a new server: point the mail A record (and the PTR) to its address, and check Server health."</li>
                            </ol>
                            <p class="muted small">"To try a backup without touching the live data, load it into a throwaway Postgres container and look around with psql."</p>
                        </div>
                </details>
            }})}
        </div>
    }
}
