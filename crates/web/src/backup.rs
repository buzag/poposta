//! Admin → Backup: what is backed up and how to restore it, automatic daily
//! backups to an S3-compatible server, and the recent backups.

use crate::api;
use crate::state::ctx;
use crate::util::{self, icon};
use leptos::prelude::*;
use leptos::task::spawn_local;
use poposta_api_types::{backup_mode, ActionResult, BackupOverview, BackupSettingsUpdate};

#[component]
pub fn BackupPage() -> impl IntoView {
    let ctx = ctx();
    let info = RwSignal::new(None::<BackupOverview>);
    let reload = RwSignal::new(0u64);
    let busy = RwSignal::new(false);
    let enabled = RwSignal::new(true);
    let endpoint = RwSignal::new(String::new());
    let region = RwSignal::new(String::new());
    let bucket = RwSignal::new(String::new());
    let prefix = RwSignal::new("poposta".to_string());
    let access = RwSignal::new(String::new());
    let secret = RwSignal::new(String::new());
    let secret_set = RwSignal::new(false);
    let path_style = RwSignal::new(true);
    let time = RwSignal::new("03:00".to_string());
    let tz = RwSignal::new("Europe/Budapest".to_string());
    let keep = RwSignal::new("14".to_string());
    let mode = RwSignal::new(backup_mode::INCREMENTAL.to_string());
    let editing = RwSignal::new(false);
    Effect::new(move |_| {
        let _ = reload.get();
        spawn_local(async move {
            match api::get::<BackupOverview>("/admin/backup").await {
                Ok(o) => {
                    if let Some(s) = &o.settings {
                        if !editing.get_untracked() {
                            enabled.set(s.enabled);
                            endpoint.set(s.endpoint.clone());
                            region.set(s.region.clone());
                            bucket.set(s.bucket.clone());
                            prefix.set(s.prefix.clone());
                            access.set(s.access_key.clone());
                            secret_set.set(s.secret_set);
                            path_style.set(s.path_style);
                            time.set(s.time.clone());
                            tz.set(s.timezone.clone());
                            keep.set(s.keep_last.to_string());
                            mode.set(s.mode.clone());
                        }
                    } else {
                        editing.set(true);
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
    let call = move |path: &'static str, put: bool| {
        let b = body();
        busy.set(true);
        spawn_local(async move {
            let r = if put { api::put::<_, ActionResult>(path, &b).await } else { api::post::<_, ActionResult>(path, &b).await };
            busy.set(false);
            match r {
                Ok(r) => {
                    ctx.toast(r.message, None);
                    if put {
                        editing.set(false);
                        secret.set(String::new());
                    }
                    reload.update(|n| *n += 1);
                }
                Err(e) => ctx.error(&e),
            }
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
    let field = move |label: &'static str, hint: &'static str, sig: RwSignal<String>, placeholder: &'static str| {
        view! {
            <label class="grow">{label}{(!hint.is_empty()).then(|| view! { <small class="muted">" "{hint}</small> })}
                <input prop:value=move || sig.get() on:input=move |ev| sig.set(event_target_value(&ev)) placeholder=placeholder disabled=move || !editing.get()/>
            </label>
        }
    };
    view! {
        <div class="admin-body">
            <div class="page-head"><h1>"Backup"</h1></div>
            {move || info.get().map(|o| view! {
                {o.tools_error.clone().map(|e| view! {
                    <section class="card"><p class="warning-text"><b>"Backups can't run here: "</b>{e}</p></section>
                })}
                <section class="card">
                    <h2>"What is backed up"</h2>
                    <p>"A copy of the whole database server, compressed with gzip. It holds:"</p>
                    <ul class="backup-list">
                        <li><b>"PoPosta"</b>": users, mailboxes and roles, labels, notes and assignments, drafts, signatures, the address book, bots and keys, working hours, statistics, the audit log and all settings."</li>
                        {if o.mail_included {
                            view! { <li><b>"Stalwart (the mail server)"</b>": all mail with attachments, mail accounts and passwords, domains, DKIM signing keys, spam filter training and the mail server's settings."</li> }.into_any()
                        } else {
                            view! { <li class="warning-text"><b>"The mail itself is not in this database."</b>" Stalwart keeps it elsewhere (in all-in-one images set up before 0.1.0: RocksDB in /data/stalwart). Back up the whole /data volume too, with the container stopped."</li> }.into_any()
                        }}
                    </ul>
                    <p class="muted small">"Now: "{o.databases.iter().map(|d| format!("{} ({})", d.name, util::human_size(d.size_bytes))).collect::<Vec<_>>().join(", ")}
                        ". The file is smaller: text compresses well, attachments less so."</p>
                    <h3>"Not in the backup: keep these yourself"</h3>
                    <ul class="backup-list">
                        <li><b>"The environment file"</b>" (deploy/dev/poposta.env and stalwart-admin.env on the server): the database password, the Stalwart admin and service passwords, the URL secret. Keep a copy in a password manager."</li>
                        <li><b>"DNS records"</b>" of the mail domains (MX, SPF, DKIM, DMARC) and the server's reverse DNS (PTR): they live at the domain and hosting providers."</li>
                        <li><b>"The firewall and the server set-up"</b>" (deploy/firewall), and the PoPosta code itself (on GitHub)."</li>
                    </ul>
                    <p class="muted small">"The backup is not encrypted: it contains every mail. Use a private bucket that only you can read, ideally on a different provider than this server."</p>
                </section>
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
                <section class="card">
                    <div class="card-head">
                        <h2>"Automatic backup to S3"</h2>
                        <Show when=move || !editing.get()>
                            <button class="icon-text" on:click=move |_| editing.set(true)><i inner_html=icon("pen")></i>"Change"</button>
                        </Show>
                    </div>
                    <p class="muted small">"Any S3-compatible server: MinIO, Garage, Ceph, Backblaze B2, Wasabi, Hetzner, Amazon S3…"
                        {o.next_run.map(|t| format!(" Next automatic backup: {}.", util::full_time(t)))}</p>
                    <div class="work-form">
                        <div class="work-row">
                            {field("S3 address", "", endpoint, "https://s3.example.com")}
                            {field("Region", "if the provider asks for one", region, "us-east-1")}
                        </div>
                        <div class="work-row">
                            {field("Bucket", "", bucket, "my-backups")}
                            {field("Folder in the bucket", "", prefix, "poposta")}
                        </div>
                        <div class="work-row">
                            {field("Access key", "", access, "")}
                            <label class="grow">"Secret key"
                                <input type="password" autocomplete="new-password" prop:value=move || secret.get() on:input=move |ev| secret.set(event_target_value(&ev))
                                    placeholder=move || if secret_set.get() { "unchanged" } else { "" } disabled=move || !editing.get()/>
                            </label>
                        </div>
                        <label class="check-inline"><input type="checkbox" prop:checked=move || path_style.get() on:change=move |ev| path_style.set(event_target_checked(&ev)) disabled=move || !editing.get()/>
                            "Bucket name in the path (MinIO, Garage and most self-hosted servers; untick for Amazon S3 style bucket.host addresses)"</label>
                        <fieldset class="backup-modes" disabled=move || !editing.get()>
                            <legend>"How backups are kept"</legend>
                            {[
                                (backup_mode::INCREMENTAL, "Incremental (recommended)", "Every day a small file with the databases, without the mail. Each mail file is uploaded once, to mail-files/ in the folder, and stays as long as a kept backup needs it. 100 GB of mail takes about 100 GB, not 100 GB a day."),
                                (backup_mode::COPIES, "Full copies", "Every backup is one complete file with all mail. Simple to restore, but each copy is as large as all the mail."),
                                (backup_mode::SINGLE, "One file, overwritten", "One complete file, poposta-latest.sql.gz, replaced every time. PoPosta deletes nothing: keep the history on the S3 server (versioning, lifecycle rules, your own tools)."),
                            ].into_iter().map(|(value, label, hint)| view! {
                                <label class="backup-mode">
                                    <input type="radio" name="backup-mode" prop:checked=move || mode.get() == value on:change=move |_| mode.set(value.to_string())/>
                                    <span><b>{label}</b><small class="muted">{hint}</small></span>
                                </label>
                            }).collect_view()}
                        </fieldset>
                        <div class="work-row">
                            <label>"Every day at"<input type="time" prop:value=move || time.get() on:input=move |ev| time.set(event_target_value(&ev)) disabled=move || !editing.get()/></label>
                            {field("Time zone", "", tz, "Europe/Budapest")}
                            <Show when=move || mode.get() != backup_mode::SINGLE>
                                <label>"Keep the last"<input type="number" min="1" max="1000" class="narrow" prop:value=move || keep.get() on:input=move |ev| keep.set(event_target_value(&ev)) disabled=move || !editing.get()/><small class="muted">"backups"</small></label>
                            </Show>
                        </div>
                        <label class="check-inline"><input type="checkbox" prop:checked=move || enabled.get() on:change=move |ev| enabled.set(event_target_checked(&ev)) disabled=move || !editing.get()/>
                            "Back up automatically every day"</label>
                        <div class="work-actions">
                            <Show when=move || editing.get()>
                                <button class="primary" disabled=move || busy.get() on:click=move |_| call("/admin/backup", true)>"Save"</button>
                                <button disabled=move || busy.get() on:click=move |_| call("/admin/backup/test", false)>"Test the connection"</button>
                                {let has = o.settings.is_some(); has.then(|| view! {
                                    <button on:click=move |_| { editing.set(false); secret.set(String::new()); reload.update(|n| *n += 1); }>"Cancel"</button>
                                })}
                            </Show>
                            <Show when=move || !editing.get()>
                                <button class="primary icon-text" disabled=move || busy.get() || info.with(|i| i.as_ref().is_some_and(|i| i.runs.first().is_some_and(|r| r.status == "running")))
                                    on:click=run_now><i inner_html=icon("refresh")></i>"Back up now"</button>
                            </Show>
                        </div>
                    </div>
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
            })}
        </div>
    }
}
