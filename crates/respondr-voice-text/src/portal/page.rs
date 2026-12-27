//! The client portal's pages, in the agency's brand. Plain HTML with one script
//! (`/portal/app.js`, from `ui/portal-app.js`). Every agency value is escaped.

use super::PortalSettings;

pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn head(s: &PortalSettings, title: &str) -> String {
    let icon = s
        .favicon_url
        .as_deref()
        .or(s.logo_url.as_deref())
        .map(|u| format!("<link rel=\"icon\" href=\"{}\">", esc(u)))
        .unwrap_or_default();
    format!(
        r#"<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>{icon}
<style>
:root {{ --primary: {p}; --accent: {a}; --bg: {bg}; --card: #ffffff; --ink: #1b1f24; --ink2: #545b66; --line: #e3e6ea; --gray: #8a929c; }}
@media (prefers-color-scheme: dark) {{ :root {{ --bg: #121417; --card: #1c1f24; --ink: #eef0f3; --ink2: #a9b0ba; --line: #2d3138; --gray: #7d8590; }} }}
* {{ box-sizing: border-box; }}
body {{ margin: 0; font: 15px/1.45 system-ui, -apple-system, "Segoe UI", Roboto, sans-serif; background: var(--bg); color: var(--ink); }}
header {{ background: var(--primary); color: #fff; padding: 14px 24px; display: flex; align-items: center; gap: 14px; }}
header img {{ height: 34px; max-width: 160px; object-fit: contain; background: #fff; border-radius: 6px; padding: 3px; }}
header h1 {{ font-size: 18px; margin: 0; font-weight: 600; flex: 1; }}
header form button {{ background: transparent; color: #fff; border: 1px solid rgba(255,255,255,.6); border-radius: 6px; padding: 6px 12px; cursor: pointer; }}
main {{ max-width: 1100px; margin: 0 auto; padding: 20px; }}
.card {{ background: var(--card); border: 1px solid var(--line); border-radius: 10px; padding: 18px; margin-bottom: 16px; }}
.btn {{ background: var(--primary); color: #fff; border: 0; border-radius: 8px; padding: 10px 16px; font-size: 15px; cursor: pointer; text-decoration: none; display: inline-block; }}
.btn.ghost {{ background: transparent; color: var(--primary); border: 1px solid var(--primary); }}
input[type=email], select, input[type=date] {{ font-size: 15px; padding: 9px 10px; border: 1px solid var(--line); border-radius: 8px; background: var(--card); color: var(--ink); }}
.muted {{ color: var(--ink2); }}
.login {{ max-width: 420px; margin: 60px auto; }}
.login input[type=email] {{ width: 100%; margin: 10px 0 14px; }}
.foot {{ text-align: center; color: var(--ink2); font-size: 13px; padding: 20px; }}
.foot.powered {{ font-size: 12px; padding-top: 0; }}
</style></head>"#,
        title = esc(title),
        icon = icon,
        p = esc(&s.primary_color),
        a = esc(&s.accent_color),
        bg = esc(&s.background_color),
    )
}

fn logo(s: &PortalSettings) -> String {
    s.logo_url
        .as_deref()
        .map(|u| format!("<img src=\"{}\" alt=\"\">", esc(u)))
        .unwrap_or_default()
}

fn support(s: &PortalSettings) -> String {
    let mut parts = vec![];
    if let Some(e) = &s.support_email {
        parts.push(format!("<a href=\"mailto:{0}\">{0}</a>", esc(e)));
    }
    if let Some(p) = &s.support_phone {
        parts.push(esc(p));
    }
    let q = if parts.is_empty() {
        String::new()
    } else {
        format!("<div class=\"foot\">Questions? {}</div>", parts.join(" · "))
    };
    if s.powered_by {
        format!("{q}<div class=\"foot powered\">{}</div>", super::POWERED_BY)
    } else {
        q
    }
}

pub fn login(s: &PortalSettings, note: Option<&str>) -> String {
    format!(
        r#"{head}<body><header>{logo}<h1>{name}</h1></header><main><div class="card login">
<h2 style="margin-top:0">Sign in to your dashboard</h2>
<p class="muted">{msg}</p>
{note}
<form method="post" action="/portal/login"><label for="email">Your email</label>
<input id="email" name="email" type="email" required autocomplete="email">
<button class="btn" type="submit">Email me a sign-in link</button></form>
<p class="muted" style="font-size:13px">No password needed. The link works once and expires in 15 minutes.</p>
</div>{support}</main></body></html>"#,
        head = head(s, &format!("{} dashboard", s.display_name)),
        logo = logo(s),
        name = esc(&s.display_name),
        msg = esc(s
            .login_message
            .as_deref()
            .unwrap_or("See your calls, texts and bookings at any time.")),
        note = note
            .map(|n| format!("<p><strong>{}</strong></p>", esc(n)))
            .unwrap_or_default(),
        support = support(s),
    )
}

pub fn link_sent(s: &PortalSettings) -> String {
    format!(
        r#"{head}<body><header>{logo}<h1>{name}</h1></header><main><div class="card login">
<h2 style="margin-top:0">Check your email</h2>
<p>If that email has a dashboard login, a sign-in link is on its way. It expires in 15 minutes.</p>
<p><a href="/portal">Back</a></p></div>{support}</main></body></html>"#,
        head = head(s, &format!("{} dashboard", s.display_name)),
        logo = logo(s),
        name = esc(&s.display_name),
        support = support(s),
    )
}

pub fn dashboard(s: &PortalSettings, business: &str, user_name: &str) -> String {
    format!(
        r#"{head}<body><header>{logo}<h1>{name}</h1><span class="muted" style="color:#fff;opacity:.85">{who}</span>
<form method="post" action="/portal/logout"><button type="submit">Sign out</button></form></header>
<main><div id="app" data-business="{business}"><div class="card">Loading your dashboard…</div></div>{support}</main>
<script type="module" src="/portal/app.js"></script></body></html>"#,
        head = head(s, &format!("{business} · {}", s.display_name)),
        logo = logo(s),
        name = esc(&s.display_name),
        who = esc(user_name),
        business = esc(business),
        support = support(s),
    )
}

pub fn not_found() -> String {
    "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>Not found</title></head><body style=\"font-family:system-ui;padding:40px\"><p>Page not found.</p></body></html>".into()
}
