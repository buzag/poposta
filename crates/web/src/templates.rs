//! Templates, Gmail style: the Templates menu in the composer (insert, save
//! the draft as a template, overwrite or delete one) and the Templates page
//! of a mailbox (/i/:inbox/templates) to write, rename and delete them.
//!
//! Team templates are shared by the mailbox (its Users and Managers change
//! them); personal ones only their owner sees. Neither carries a signature.

use crate::api;
use crate::compose::{FormatButtons, SavedRange};
use crate::state::{ctx, ComposeInit};
use crate::ui::MailboxChip;
use crate::util::{self, icon};
use leptos::prelude::*;
use leptos::task::spawn_local;
use leptos_meta::Title;
use leptos_router::components::A;
use leptos_router::hooks::use_params_map;
use poposta_api_types::*;
use poposta_core::template;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Insert,
    Save,
    Overwrite,
    Delete,
}

/// The Templates button and menu of the composer.
#[component]
pub fn TemplatesMenu(
    inbox_id: String,
    editor: NodeRef<leptos::html::Div>,
    saved_range: StoredValue<Option<SavedRange>, LocalStorage>,
    subject: RwSignal<String>,
    /// Replies keep their "Re: …" subject: it is neither filled nor saved.
    in_thread: bool,
    on_change: Callback<()>,
) -> impl IntoView {
    let ctx = ctx();
    let inbox_id = StoredValue::new(inbox_id);
    let open = RwSignal::new(false);
    let mode = RwSignal::new(Mode::Insert);
    let list = RwSignal::new(None::<Vec<TemplateInfo>>);
    let new_name = RwSignal::new(String::new());
    let can_team = move || ctx.inbox(&inbox_id.get_value()).map(|i| i.role.can_organize()).unwrap_or(false);
    let personal = RwSignal::new(false);
    let slug = move || ctx.inbox(&inbox_id.get_value()).map(|i| i.slug).unwrap_or_default();
    // Confirmations are asked from inside the menu, which closes first:
    // their callbacks must belong to the composer, not to the menu.
    let owner = StoredValue::new_local(Owner::current());
    let ask = move |title: &'static str, message: String, action: &'static str, on_yes: Box<dyn Fn()>| {
        let run = move || ctx.ask(title, message.clone(), action, move || on_yes());
        match owner.get_value() {
            Some(o) => o.with(run),
            None => run(),
        }
    };

    let load = move || {
        spawn_local(async move {
            match api::get::<Vec<TemplateInfo>>(&format!("/inboxes/{}/templates", api::enc(&inbox_id.get_value()))).await {
                Ok(l) => list.set(Some(l)),
                Err(e) => {
                    list.set(Some(vec![]));
                    ctx.error(&e);
                }
            }
        });
    };
    let close = move || {
        open.set(false);
        mode.set(Mode::Insert);
    };
    let toggle = move |_| {
        if open.get_untracked() {
            close();
        } else {
            mode.set(Mode::Insert);
            open.set(true);
            load();
        }
    };

    let insert = move |t: TemplateInfo| {
        close();
        if let Some(el) = editor.get_untracked() {
            put_template(&el, saved_range.get_value(), &t.body);
        }
        if let Some(s) = template::subject_to_fill(&subject.get_untracked(), &t.subject) {
            subject.set(s);
        }
        on_change.run(());
    };
    // The draft's own text: without the signature and the quoted message.
    let draft_body = move || editor.get_untracked().map(|el| draft_html(&el)).unwrap_or_default();
    let draft_subject = move || if in_thread { String::new() } else { subject.get_untracked() };

    let save_new = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let req = TemplateInput {
            name: new_name.get_untracked(),
            subject: draft_subject(),
            body: draft_body(),
            personal: personal.get_untracked() || !can_team(),
        };
        spawn_local(async move {
            match api::post::<_, TemplateInfo>(&format!("/inboxes/{}/templates", api::enc(&inbox_id.get_value())), &req).await {
                Ok(t) => {
                    ctx.toast(format!("Saved as template \"{}\"", t.name), None);
                    new_name.set(String::new());
                    close();
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let overwrite = move |t: TemplateInfo| {
        close();
        let (body, subject) = (draft_body(), draft_subject());
        let what = if in_thread { "this draft's text" } else { "this draft's subject and text" };
        ask("Overwrite template?", format!("\"{}\" gets {what}. Its old text is replaced.", t.name), "Overwrite", Box::new(move || {
            let req = TemplateUpdate { name: None, subject: (!in_thread).then(|| subject.clone()), body: Some(body.clone()) };
            let id = t.id.clone();
            spawn_local(async move {
                match api::put::<_, TemplateInfo>(&format!("/templates/{}", api::enc(&id)), &req).await {
                    Ok(t) => ctx.toast(format!("Template \"{}\" overwritten", t.name), None),
                    Err(e) => ctx.error(&e),
                }
            });
        }));
    };
    let delete = move |t: TemplateInfo| {
        close();
        let who = if t.personal { "It is your personal template." } else { "Everyone in the mailbox loses it." };
        ask("Delete template?", format!("\"{}\" is deleted for good. {who}", t.name), "Delete", Box::new(move || {
            let id = t.id.clone();
            spawn_local(async move {
                match api::delete::<ActionResult>(&format!("/templates/{}", api::enc(&id))).await {
                    Ok(r) => ctx.toast(r.message, None),
                    Err(e) => ctx.error(&e),
                }
            });
        }));
    };

    // One list of templates (team first, then mine) calling `pick`.
    let entries = move |only_editable: bool, pick: Callback<TemplateInfo>| {
        move || match list.get() {
            None => view! { <div class="menu-note">"Loading…"</div> }.into_any(),
            Some(l) => {
                let l: Vec<TemplateInfo> = l.into_iter().filter(|t| !only_editable || t.can_edit).collect();
                if l.is_empty() {
                    let msg = if only_editable { "No templates you can change." } else { "No templates yet. Save this draft as one." };
                    return view! { <div class="menu-note">{msg}</div> }.into_any();
                }
                let (team, mine): (Vec<_>, Vec<_>) = l.into_iter().partition(|t| !t.personal);
                let group = move |title: &'static str, items: Vec<TemplateInfo>| {
                    (!items.is_empty()).then(|| view! {
                        <div class="menu-section">{title}</div>
                        {items.into_iter().map(|t| {
                            let tip = poposta_core::display::html_to_text(&t.body).chars().take(300).collect::<String>();
                            let name = t.name.clone();
                            view! {
                                <button type="button" class="menu-item" role="menuitem" title=tip on:click=move |_| pick.run(t.clone())>
                                    <span class="tpl-name">{name}</span>
                                </button>
                            }
                        }).collect_view()}
                    })
                };
                view! { {group("Team", team)}{group("Only me", mine)} }.into_any()
            }
        }
    };

    view! {
        <span class="templates-tool">
            <button type="button" class="icon-text" aria-haspopup="menu" aria-expanded=move || open.get().to_string()
                title="Insert a template, or save this draft as one"
                on:mousedown=move |ev| {
                    // Keep the caret: the template goes where you were typing.
                    ev.prevent_default();
                    if let Some(el) = editor.get_untracked() { saved_range.set_value(crate::compose::save_range(&el)); }
                }
                on:click=toggle>
                <i inner_html=icon("page")></i>"Templates"
            </button>
            <Show when=move || open.get()>
                <div class="menu-backdrop" on:click=move |_| close()></div>
                <div class="account-menu templates-menu" role="menu" on:keydown=move |ev| if ev.key() == "Escape" { close() }>
                    {move || match mode.get() {
                        Mode::Insert => view! {
                            <div class="menu-head">"Insert template"</div>
                            {entries(false, Callback::new(insert))}
                            <div class="menu-sep"></div>
                            <button type="button" class="menu-item" on:click=move |_| { mode.set(Mode::Save); personal.set(!can_team()); util::after(30, || util::focus("template-new-name")); }>
                                <i inner_html=icon("plus")></i><span>"Save draft as template"</span>
                            </button>
                            <button type="button" class="menu-item" on:click=move |_| mode.set(Mode::Overwrite)>
                                <i inner_html=icon("refresh")></i><span>"Overwrite template"</span><small>"›"</small>
                            </button>
                            <button type="button" class="menu-item" on:click=move |_| mode.set(Mode::Delete)>
                                <i inner_html=icon("trash")></i><span>"Delete template"</span><small>"›"</small>
                            </button>
                            <A href=move || format!("/i/{}/templates", slug()) attr:class="menu-item" on:click=move |_| close()>
                                <i inner_html=icon("settings")></i><span>"Manage templates"</span>
                            </A>
                        }.into_any(),
                        Mode::Save => view! {
                            <div class="menu-head"><button type="button" class="icon" aria-label="Back" on:click=move |_| mode.set(Mode::Insert)><i inner_html=icon("back")></i></button>"Save draft as template"</div>
                            <form class="template-save" on:submit=save_new>
                                <input id="template-new-name" placeholder="Template name" maxlength="100" required=true
                                    prop:value=move || new_name.get() on:input=move |ev| new_name.set(event_target_value(&ev))/>
                                <div class="segmented" role="group" aria-label="Who can use it">
                                    <button type="button" class:on=move || !personal.get() prop:disabled=move || !can_team()
                                        title=move || if can_team() { "Everyone in this mailbox can use it" } else { "Team templates need the User role" }
                                        on:click=move |_| personal.set(false)>"Team"</button>
                                    <button type="button" class:on=move || personal.get() title="Only you see it" on:click=move |_| personal.set(true)>"Only me"</button>
                                </div>
                                <small class="hint">{if in_thread { "Saves the text, without your signature and the quoted message." } else { "Saves the subject and text, without your signature." }}</small>
                                <div class="dialog-actions"><button class="primary" type="submit">"Save template"</button></div>
                            </form>
                        }.into_any(),
                        Mode::Overwrite => view! {
                            <div class="menu-head"><button type="button" class="icon" aria-label="Back" on:click=move |_| mode.set(Mode::Insert)><i inner_html=icon("back")></i></button>"Overwrite template"</div>
                            {entries(true, Callback::new(overwrite))}
                        }.into_any(),
                        Mode::Delete => view! {
                            <div class="menu-head"><button type="button" class="icon" aria-label="Back" on:click=move |_| mode.set(Mode::Insert)><i inner_html=icon("back")></i></button>"Delete template"</div>
                            {entries(true, Callback::new(delete))}
                        }.into_any(),
                    }}
                </div>
            </Show>
        </span>
    }
}

/// The Templates page of a mailbox: the list on the left, the selected
/// template (or a new one) in an editor on the right.
#[component]
pub fn TemplatesPage() -> impl IntoView {
    let ctx = ctx();
    let params = use_params_map();
    let slug = Memo::new(move |_| params.read().get("inbox").unwrap_or_default());
    let inbox = Memo::new(move |_| ctx.inbox(&slug.get()));
    let list = RwSignal::new(None::<Vec<TemplateInfo>>);
    let reload = RwSignal::new(0u64);
    // None: nothing open; Some("") a new template; Some(id) that template.
    let open = RwSignal::new(None::<String>);
    let name = RwSignal::new(String::new());
    let subject = RwSignal::new(String::new());
    let body = RwSignal::new(String::new());
    let personal = RwSignal::new(false);
    let saving = RwSignal::new(false);
    let editor = NodeRef::<leptos::html::Div>::new();

    Effect::new(move |_| {
        let (s, _) = (slug.get(), reload.get());
        if s.is_empty() || s == "all" {
            list.set(Some(vec![]));
            return;
        }
        spawn_local(async move {
            match api::get::<Vec<TemplateInfo>>(&format!("/inboxes/{}/templates", api::enc(&s))).await {
                Ok(l) => list.set(Some(l)),
                Err(e) => ctx.error(&e),
            }
        });
    });
    // Another mailbox: close the editor.
    Effect::new(move |prev: Option<String>| {
        let s = slug.get();
        if prev.is_some_and(|p| p != s) {
            open.set(None);
        }
        s
    });

    let current = move || -> Option<TemplateInfo> {
        let id = open.get()?;
        list.with(|l| l.as_ref().and_then(|l| l.iter().find(|t| t.id == id).cloned()))
    };
    let can_team = move || inbox.get().map(|i| i.role.can_organize()).unwrap_or(false);
    let editable = move || match open.get() {
        Some(id) if id.is_empty() => true,
        Some(_) => current().map(|t| t.can_edit).unwrap_or(false),
        None => false,
    };

    // Fill the form when another template is opened (not when the list reloads).
    Effect::new(move |_| {
        let id = open.get();
        let Some(el) = editor.get() else { return };
        let t = id.as_deref().filter(|i| !i.is_empty()).and_then(|i| list.with_untracked(|l| l.as_ref().and_then(|l| l.iter().find(|t| t.id == i).cloned())));
        let (n, s, b, p) = match t {
            Some(t) => (t.name, t.subject, t.body, t.personal),
            None => (String::new(), String::new(), String::new(), !untrack(can_team)),
        };
        name.set(n);
        subject.set(s);
        el.set_inner_html(&b);
        body.set(b);
        personal.set(p);
    });

    let start_new = move || {
        open.set(Some(String::new()));
        util::after(30, || util::focus("template-name"));
    };
    let save = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let Some(id) = open.get_untracked() else { return };
        if let Some(el) = editor.get_untracked() {
            body.set(el.inner_html());
        }
        saving.set(true);
        spawn_local(async move {
            let res = if id.is_empty() {
                let req = TemplateInput { name: name.get_untracked(), subject: subject.get_untracked(), body: body.get_untracked(), personal: personal.get_untracked() };
                api::post::<_, TemplateInfo>(&format!("/inboxes/{}/templates", api::enc(&slug.get_untracked())), &req).await
            } else {
                let req = TemplateUpdate { name: Some(name.get_untracked()), subject: Some(subject.get_untracked()), body: Some(body.get_untracked()) };
                api::put::<_, TemplateInfo>(&format!("/templates/{}", api::enc(&id)), &req).await
            };
            saving.set(false);
            match res {
                Ok(t) => {
                    ctx.toast(format!("Template \"{}\" saved", t.name), None);
                    // Put the saved version in the list before selecting it, so
                    // the form isn't refilled from an older copy.
                    list.update(|l| if let Some(l) = l {
                        l.retain(|x| x.id != t.id);
                        l.push(t.clone());
                        l.sort_by_key(|x| x.name.to_lowercase());
                    });
                    open.set(Some(t.id));
                    reload.update(|r| *r += 1);
                }
                Err(e) => ctx.error(&e),
            }
        });
    };
    let delete = move |_| {
        let Some(t) = current() else { return };
        let who = if t.personal { "It is your personal template." } else { "Everyone in the mailbox loses it." };
        ctx.ask("Delete template?", format!("\"{}\" is deleted for good. {who}", t.name), "Delete", move || {
            let id = t.id.clone();
            spawn_local(async move {
                match api::delete::<ActionResult>(&format!("/templates/{}", api::enc(&id))).await {
                    Ok(r) => {
                        ctx.toast(r.message, None);
                        open.set(None);
                        reload.update(|r| *r += 1);
                    }
                    Err(e) => ctx.error(&e),
                }
            });
        });
    };
    let write_with = move |_| {
        let (Some(i), Some(t)) = (inbox.get_untracked(), current()) else { return };
        if !i.role.can_draft() {
            ctx.toast("You can read this mailbox but not write from it", None);
            return;
        }
        ctx.compose.set(Some(ComposeInit { inbox_id: i.id.clone(), from: i.address.clone(), subject: t.subject, body: t.body, ..Default::default() }));
    };

    let title = move || match inbox.get() {
        Some(i) => format!("Templates · {} — PoPosta", i.display_name),
        None => "Templates — PoPosta".to_string(),
    };
    let row = move |t: TemplateInfo| {
        let id = t.id.clone();
        let id2 = t.id.clone();
        let preview = poposta_core::display::html_to_text(&t.body).split_whitespace().collect::<Vec<_>>().join(" ");
        let sub = if t.subject.is_empty() { preview } else { format!("{} — {preview}", t.subject) };
        view! {
            <button type="button" class="tpl-row" class:active=move || open.get().as_deref() == Some(id.as_str())
                on:click=move |_| open.set(Some(id2.clone()))>
                <b>{t.name.clone()}</b>
                <small>{sub}</small>
            </button>
        }
    };

    view! {
        <Title text=title/>
        <section class="templates-page">
            <div class="mail-controls">
                <div class="toolbar">
                    {move || inbox.get().map(|i| view! { <span class="list-scope"><MailboxChip inbox=i/></span> })}
                    <span class="list-heading">"Templates"</span>
                    <span>{move || list.with(|l| l.as_ref().map(|l| format!("{} {}", l.len(), if l.len() == 1 { "template" } else { "templates" })).unwrap_or_default())}</span>
                    <Show when=move || inbox.get().is_some()>
                        <button class="icon-text push-right" on:click=move |_| start_new()><i inner_html=icon("plus")></i>"New template"</button>
                    </Show>
                </div>
            </div>
            <div class="templates-body">
                <Show when=move || inbox.get().is_some() fallback=|| view! { <div class="empty">"Open a mailbox to see its templates."</div> }>
                    <p class="hint">"Canned messages for this mailbox. Insert one from the Templates button in a message you write. Team templates are shared with everyone in the mailbox (Users and Managers change them); \"Only me\" templates are yours alone. Signatures are added separately."</p>
                    <div class="templates-split">
                        <div class="tpl-list">
                            {move || match list.get() {
                                None => view! { <div class="loading-state"><span class="spinner"></span>"Loading templates…"</div> }.into_any(),
                                Some(l) if l.is_empty() => view! { <div class="empty">"No templates yet. Use New template, or save a draft as one from its Templates button."</div> }.into_any(),
                                Some(l) => {
                                    let (team, mine): (Vec<_>, Vec<_>) = l.into_iter().partition(|t| !t.personal);
                                    view! {
                                        {(!team.is_empty()).then(|| view! { <div class="menu-section">"Team"</div>{team.into_iter().map(row).collect_view()} })}
                                        {(!mine.is_empty()).then(|| view! { <div class="menu-section">"Only me"</div>{mine.into_iter().map(row).collect_view()} })}
                                    }.into_any()
                                }
                            }}
                        </div>
                        <form class="card tpl-editor" class:closed=move || open.get().is_none() on:submit=save>
                            <label>"Name"<input id="template-name" maxlength="100" required=true prop:readonly=move || !editable()
                                prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))/></label>
                            <Show when=move || open.get().is_some_and(|id| id.is_empty())>
                                <div class="tpl-scope">
                                    <span>"For"</span>
                                    <div class="segmented" role="group" aria-label="Who can use it">
                                        <button type="button" class:on=move || !personal.get() prop:disabled=move || !can_team()
                                            title=move || if can_team() { "Everyone in this mailbox can use it" } else { "Team templates need the User role" }
                                            on:click=move |_| personal.set(false)>"Team"</button>
                                        <button type="button" class:on=move || personal.get() title="Only you see it" on:click=move |_| personal.set(true)>"Only me"</button>
                                    </div>
                                </div>
                            </Show>
                            <label>"Subject"<input placeholder="Optional: used when a new message has no subject yet" maxlength="500" prop:readonly=move || !editable()
                                prop:value=move || subject.get() on:input=move |ev| subject.set(event_target_value(&ev))/></label>
                            <Show when=editable>
                                <div class="toolbar-rte" role="toolbar" aria-label="Formatting">
                                    <FormatButtons editor_id="template-body" on_change=Callback::new(move |_| if let Some(el) = editor.get_untracked() { body.set(el.inner_html()) })/>
                                </div>
                            </Show>
                            <div class="rte" id="template-body" node_ref=editor role="textbox" aria-multiline="true" aria-label="Template text"
                                contenteditable=move || if editable() { "true" } else { "false" }
                                on:input=move |_| if let Some(el) = editor.get_untracked() { body.set(el.inner_html()) }></div>
                            <div class="dialog-actions">
                                <Show when=editable>
                                    <button class="primary" type="submit" prop:disabled=move || saving.get()>"Save template"</button>
                                </Show>
                                <Show when=move || open.get().is_some_and(|id| !id.is_empty())>
                                    <button type="button" class="icon-text" on:click=write_with><i inner_html=icon("pen")></i>"Write with it"</button>
                                </Show>
                                <small class="muted">{move || current().map(|t| {
                                    let who = t.updated_by.map(|p| format!(" by {}", p.name)).unwrap_or_default();
                                    let scope = if t.personal { "Only you see this template." } else if t.can_edit { "Shared with the mailbox." } else { "Shared with the mailbox; Users and Managers change it." };
                                    format!("{scope} Changed {}{who}.", util::list_time(t.updated_at))
                                })}</small>
                                <Show when=move || current().is_some_and(|t| t.can_edit)>
                                    <button type="button" class="icon-text danger push-right" on:click=delete><i inner_html=icon("trash")></i>"Delete"</button>
                                </Show>
                                <button type="button" class="icon-text" class:push-right=move || !current().is_some_and(|t| t.can_edit) on:click=move |_| open.set(None)>"Close"</button>
                            </div>
                        </form>
                    </div>
                </Show>
            </div>
        </section>
    }
}

// ---------------------------------------------------------------------------
// Editor helpers (no-ops during server rendering)
// ---------------------------------------------------------------------------

/// Puts a template into the composer. When nothing is written yet (above
/// the signature and quote) it becomes the text; otherwise it goes in at the
/// caret.
fn put_template(editor: &leptos::web_sys::HtmlDivElement, range: Option<SavedRange>, html: &str) {
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::JsCast;
        let mine = own_part(editor);
        let written: String = mine.iter().map(|n| match n.dyn_ref::<web_sys::Element>() {
            Some(e) => e.outer_html(),
            None => poposta_core::display::escape_html(&n.text_content().unwrap_or_default()),
        }).collect();
        if template::is_blank_html(&written) {
            for n in &mine {
                let _ = editor.remove_child(n);
            }
            let gap = if editor.first_child().is_some() { "<div><br></div>" } else { "" };
            let _ = editor.insert_adjacent_html("afterbegin", &format!("{html}{gap}"));
            crate::compose::focus_start(editor);
        } else {
            // No caret in the text: after what was written, above the signature.
            let range = range.or_else(|| {
                let r = web_sys::window()?.document()?.create_range().ok()?;
                r.set_start_after(mine.last()?).ok()?;
                r.collapse_with_to_start(true);
                Some(r)
            });
            crate::compose::insert_html_at(editor, range, html);
        }
    }
    #[cfg(not(feature = "hydrate"))]
    let _ = (editor, range, html);
}

/// The nodes before the signature and the quoted message: what the person wrote.
#[cfg(feature = "hydrate")]
fn own_part(editor: &web_sys::Node) -> Vec<web_sys::Node> {
    use wasm_bindgen::JsCast;
    let nodes = editor.child_nodes();
    let mut out = Vec::new();
    for i in 0..nodes.length() {
        let Some(n) = nodes.item(i) else { continue };
        if n.dyn_ref::<web_sys::Element>().is_some_and(|e| e.class_list().contains("signature") || e.class_list().contains("quote")) {
            break;
        }
        out.push(n);
    }
    out
}

/// The draft's text for a template: no signature, no quote, no blank lines
/// around it.
fn draft_html(editor: &leptos::web_sys::HtmlDivElement) -> String {
    #[cfg(feature = "hydrate")]
    {
        use wasm_bindgen::JsCast;
        let Ok(copy) = editor.clone_node_with_deep(true) else { return String::new() };
        let Ok(copy) = copy.dyn_into::<web_sys::HtmlElement>() else { return String::new() };
        let mine = own_part(&copy);
        let blank = |n: &web_sys::Node| match n.dyn_ref::<web_sys::Element>() {
            Some(e) => template::is_blank_html(&e.outer_html()),
            None => n.text_content().unwrap_or_default().trim().is_empty(),
        };
        let start = mine.iter().position(|n| !blank(n));
        let end = mine.iter().rposition(|n| !blank(n));
        match (start, end) {
            (Some(s), Some(e)) => mine[s..=e].iter().map(|n| match n.dyn_ref::<web_sys::Element>() {
                Some(el) => el.outer_html(),
                None => poposta_core::display::escape_html(&n.text_content().unwrap_or_default()),
            }).collect(),
            _ => String::new(),
        }
    }
    #[cfg(not(feature = "hydrate"))]
    {
        let _ = editor;
        String::new()
    }
}
