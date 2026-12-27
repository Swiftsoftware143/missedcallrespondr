//! What a client sees and downloads: a client-safe slice of the analytics dashboard (no credits,
//! costs, plan or other clients), as JSON for the portal page, CSV and PDF, plus the monthly
//! report email.

use super::*;
use crate::campaigns::analytics::{self, Totals};
use chrono::{Datelike, NaiveDate, TimeZone};
use chrono_tz::Tz;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClientTotals {
    pub missed_calls: u32,
    pub calls_answered: u32,
    pub voicemails: u32,
    pub texts_sent: u32,
    pub texts_received: u32,
    pub people: u32,
    pub people_replied: u32,
    pub reply_rate: f64,
    pub yes: u32,
    pub booked: u32,
    pub booking_rate: f64,
    pub callbacks_offered: u32,
    pub transferred: u32,
    pub opted_out: u32,
}

impl From<&Totals> for ClientTotals {
    fn from(t: &Totals) -> Self {
        Self {
            missed_calls: t.missed_calls,
            calls_answered: t.calls_answered,
            voicemails: t.voicemails,
            texts_sent: t.texts_sent,
            texts_received: t.texts_received,
            people: t.people,
            people_replied: t.people_replied,
            reply_rate: t.reply_rate,
            yes: t.yes,
            booked: t.booked,
            booking_rate: t.booking_rate,
            callbacks_offered: t.callbacks_offered,
            transferred: t.transferred,
            opted_out: t.opted_out,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClientDay {
    pub date: String,
    pub missed_calls: u32,
    pub texts_sent: u32,
    pub replied: u32,
    pub booked: u32,
    pub voicemails: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClientCampaign {
    pub name: String,
    pub people: u32,
    pub replied: u32,
    pub booked: u32,
    pub reply_rate: f64,
    pub booking_rate: f64,
}

/// One number on the client's dashboard, with the same number for the period before.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricValue {
    pub key: String,
    pub label: String,
    pub value: u32,
    pub previous: u32,
    /// For replies and bookings: the share of people.
    pub rate: Option<f64>,
}

/// Only what the agency chose to show (report settings). Hidden metrics aren't in it at all.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientDashboard {
    pub business_name: String,
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub metrics: Vec<MetricValue>,
    pub by_day: Vec<ClientDay>,
    /// Missed calls by weekday (0 = Monday) and hour, in the client's time zone.
    pub missed_by_hour: Vec<Vec<u32>>,
    pub campaigns: Vec<ClientCampaign>,
    pub menu_keys: BTreeMap<String, u32>,
}

/// Longest range a client can ask for.
pub const MAX_DAYS: i64 = 400;

fn pick(t: &ClientTotals, key: &str) -> (u32, Option<f64>) {
    match key {
        "missed_calls" => (t.missed_calls, None),
        "calls_answered" => (t.calls_answered, None),
        "voicemails" => (t.voicemails, None),
        "texts_sent" => (t.texts_sent, None),
        "texts_received" => (t.texts_received, None),
        "people" => (t.people, None),
        "replied" => (t.people_replied, Some(t.reply_rate)),
        "yes" => (t.yes, None),
        "booked" => (t.booked, Some(t.booking_rate)),
        "callbacks" => (t.callbacks_offered, None),
        "transferred" => (t.transferred, None),
        "opted_out" => (t.opted_out, None),
        _ => (0, None),
    }
}

pub async fn client_dashboard(
    cs: &CampaignServices,
    s: &PortalSettings,
    tenant: &Tenant,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<ClientDashboard> {
    if to <= from || to - from > Duration::days(MAX_DAYS) {
        return Err(Error::Invalid(format!(
            "pick a range of up to {MAX_DAYS} days"
        )));
    }
    let d = analytics::dashboard(cs, Some(tenant), from, to).await?;
    let (now_t, prev_t): (ClientTotals, ClientTotals) = ((&d.totals).into(), (&d.previous).into());
    let metrics = METRICS
        .iter()
        .filter(|(k, _)| s.shows(k) && !matches!(*k, "by_day" | "campaigns" | "heatmap"))
        .map(|(k, label)| {
            let (value, rate) = pick(&now_t, k);
            MetricValue {
                key: k.to_string(),
                label: label.to_string(),
                value,
                previous: pick(&prev_t, k).0,
                rate,
            }
        })
        .collect();
    Ok(ClientDashboard {
        business_name: tenant.business_name.clone(),
        from,
        to,
        metrics,
        by_day: if s.shows("by_day") {
            d.by_day
                .iter()
                .map(|r| ClientDay {
                    date: r.date.clone(),
                    missed_calls: r.missed_calls,
                    texts_sent: r.texts_sent,
                    replied: r.replied,
                    booked: r.booked,
                    voicemails: r.voicemails,
                })
                .collect()
        } else {
            vec![]
        },
        missed_by_hour: if s.shows("heatmap") {
            d.missed_by_hour
        } else {
            vec![]
        },
        campaigns: if s.shows("campaigns") {
            d.campaigns
                .iter()
                .map(|c| ClientCampaign {
                    name: c.name.clone(),
                    people: c.people,
                    replied: c.replied,
                    booked: c.booked,
                    reply_rate: c.reply_rate,
                    booking_rate: c.booking_rate,
                })
                .collect()
        } else {
            vec![]
        },
        menu_keys: if s.shows("calls_answered") {
            d.menu_keys
        } else {
            BTreeMap::new()
        },
    })
}

fn pct(x: f64) -> String {
    format!("{:.0}%", x * 100.0)
}

fn csv_cell(s: &str) -> String {
    // Quote, and stop spreadsheet formulas from running.
    let s = if s.starts_with(['=', '+', '-', '@']) {
        format!("'{s}")
    } else {
        s.to_string()
    };
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn period(tz: &Tz, d: &ClientDashboard) -> String {
    format!(
        "{} to {}",
        d.from.with_timezone(tz).format("%b %-d, %Y"),
        (d.to - Duration::seconds(1))
            .with_timezone(tz)
            .format("%b %-d, %Y")
    )
}

fn summary_lines(d: &ClientDashboard) -> Vec<(String, String)> {
    d.metrics
        .iter()
        .map(|m| {
            (
                m.label.clone(),
                match m.rate {
                    Some(r) => format!("{} ({})", m.value, pct(r)),
                    None => m.value.to_string(),
                },
            )
        })
        .collect()
}

pub fn to_csv(s: &PortalSettings, tenant: &Tenant, d: &ClientDashboard) -> String {
    let tz: Tz = tenant
        .timezone
        .parse()
        .unwrap_or(chrono_tz::America::New_York);
    let mut o = String::new();
    o.push_str(&format!(
        "{},{}\n",
        csv_cell(&s.display_name),
        csv_cell(&format!("{} report", d.business_name))
    ));
    o.push_str(&format!(
        "{},{}\n\n",
        csv_cell("Period"),
        csv_cell(&period(&tz, d))
    ));
    o.push_str("\"Summary\",\"Value\"\n");
    for (k, v) in summary_lines(d) {
        o.push_str(&format!("{},{}\n", csv_cell(&k), csv_cell(&v)));
    }
    if !d.by_day.is_empty() {
        o.push_str(
            "\n\"Date\",\"Missed calls\",\"Texts sent\",\"Replied\",\"Booked\",\"Voicemails\"\n",
        );
        for r in &d.by_day {
            o.push_str(&format!(
                "{},{},{},{},{},{}\n",
                csv_cell(&r.date),
                r.missed_calls,
                r.texts_sent,
                r.replied,
                r.booked,
                r.voicemails
            ));
        }
    }
    if !d.campaigns.is_empty() {
        o.push_str(
            "\n\"Campaign\",\"People\",\"Replied\",\"Booked\",\"Reply rate\",\"Booking rate\"\n",
        );
        for c in &d.campaigns {
            o.push_str(&format!(
                "{},{},{},{},{},{}\n",
                csv_cell(&c.name),
                c.people,
                c.replied,
                c.booked,
                csv_cell(&pct(c.reply_rate)),
                csv_cell(&pct(c.booking_rate))
            ));
        }
    }
    o
}

// ---- PDF (hand-built, Helvetica, US Letter)

fn pdf_text(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii() && !c.is_ascii_control() {
                c
            } else {
                '?'
            }
        })
        .collect::<String>()
        .replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)")
}

fn rgb(hex: &str) -> (f32, f32, f32) {
    let p = |i: usize| {
        u8::from_str_radix(hex.get(i..i + 2).unwrap_or("00"), 16).unwrap_or(0) as f32 / 255.0
    };
    (p(1), p(3), p(5))
}

enum Line {
    Heading(String),
    Row(String, String),
    Cols(Vec<String>),
    Gap,
}

pub fn to_pdf(s: &PortalSettings, tenant: &Tenant, d: &ClientDashboard) -> Vec<u8> {
    let tz: Tz = tenant
        .timezone
        .parse()
        .unwrap_or(chrono_tz::America::New_York);
    let mut lines = vec![Line::Heading("Summary".into())];
    for (k, v) in summary_lines(d) {
        lines.push(Line::Row(k, v));
    }
    if !d.campaigns.is_empty() {
        lines.push(Line::Gap);
        lines.push(Line::Heading("By campaign".into()));
        lines.push(Line::Cols(vec![
            "Campaign".into(),
            "People".into(),
            "Replied".into(),
            "Booked".into(),
        ]));
        for c in &d.campaigns {
            lines.push(Line::Cols(vec![
                c.name.chars().take(48).collect(),
                c.people.to_string(),
                c.replied.to_string(),
                c.booked.to_string(),
            ]));
        }
    }
    if !d.by_day.is_empty() {
        lines.push(Line::Gap);
        lines.push(Line::Heading("By day".into()));
        lines.push(Line::Cols(vec![
            "Date".into(),
            "Missed calls".into(),
            "Replied".into(),
            "Booked".into(),
        ]));
        for r in &d.by_day {
            lines.push(Line::Cols(vec![
                r.date.clone(),
                r.missed_calls.to_string(),
                r.replied.to_string(),
                r.booked.to_string(),
            ]));
        }
    }
    if let Some(e) = s.support_email.as_ref().or(s.support_phone.as_ref()) {
        lines.push(Line::Gap);
        lines.push(Line::Row("Questions about this report".into(), e.clone()));
    }
    if s.powered_by {
        lines.push(Line::Gap);
        lines.push(Line::Row(super::POWERED_BY.into(), String::new()));
    }

    let (pr, pg, pb) = rgb(&s.primary_color);
    let title = pdf_text(&format!("{}: {}", s.display_name, d.business_name));
    let sub = pdf_text(&period(&tz, d));
    let mut pages: Vec<String> = vec![];
    let mut cur = String::new();
    let mut y = 0.0f32;
    let new_page = |pages: &mut Vec<String>, cur: &mut String, y: &mut f32, first: bool| {
        if !cur.is_empty() {
            pages.push(std::mem::take(cur));
        }
        cur.push_str(&format!("{pr:.3} {pg:.3} {pb:.3} rg 0 712 612 80 re f\n"));
        cur.push_str(&format!(
            "BT 1 1 1 rg /F2 18 Tf 48 752 Td ({title}) Tj ET\n"
        ));
        cur.push_str(&format!("BT 1 1 1 rg /F1 11 Tf 48 730 Td ({sub}) Tj ET\n"));
        let _ = first;
        *y = 680.0;
    };
    new_page(&mut pages, &mut cur, &mut y, true);
    for l in &lines {
        if y < 60.0 {
            new_page(&mut pages, &mut cur, &mut y, false);
        }
        match l {
            Line::Heading(h) => {
                cur.push_str(&format!(
                    "BT {pr:.3} {pg:.3} {pb:.3} rg /F2 13 Tf 48 {y:.1} Td ({}) Tj ET\n",
                    pdf_text(h)
                ));
                y -= 20.0;
            }
            Line::Row(k, v) => {
                cur.push_str(&format!(
                    "BT 0.15 0.15 0.15 rg /F1 10.5 Tf 48 {y:.1} Td ({}) Tj ET\n",
                    pdf_text(k)
                ));
                cur.push_str(&format!(
                    "BT 0.15 0.15 0.15 rg /F2 10.5 Tf 360 {y:.1} Td ({}) Tj ET\n",
                    pdf_text(v)
                ));
                y -= 16.0;
            }
            Line::Cols(c) => {
                let xs = [48.0, 330.0, 420.0, 500.0];
                for (i, t) in c.iter().enumerate().take(4) {
                    cur.push_str(&format!(
                        "BT 0.15 0.15 0.15 rg /F1 10 Tf {} {y:.1} Td ({}) Tj ET\n",
                        xs[i],
                        pdf_text(t)
                    ));
                }
                y -= 14.0;
            }
            Line::Gap => y -= 10.0,
        }
    }
    pages.push(cur);

    // Objects: 1 catalog, 2 pages, 3 F1, 4 F2, then page + content pairs.
    let n = pages.len();
    let mut objs: Vec<String> = vec![];
    objs.push("<< /Type /Catalog /Pages 2 0 R >>".into());
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 5 + i * 2)).collect();
    objs.push(format!(
        "<< /Type /Pages /Count {n} /Kids [{}] >>",
        kids.join(" ")
    ));
    objs.push(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
    );
    objs.push(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>"
            .into(),
    );
    for (i, p) in pages.iter().enumerate() {
        objs.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {} 0 R >>", 6 + i * 2));
        objs.push(format!("<< /Length {} >>\nstream\n{p}endstream", p.len()));
    }
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![];
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for off in offsets {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R /Info << /Title ({title}) /Producer ({}) >> >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1, pdf_text(&s.display_name)).as_bytes());
    out
}

/// File name for a download, e.g. `acme-plumbing-2026-12-01-to-2026-12-31`.
pub fn file_stem(tenant: &Tenant, d: &ClientDashboard) -> String {
    let tz: Tz = tenant
        .timezone
        .parse()
        .unwrap_or(chrono_tz::America::New_York);
    let slug: String = tenant
        .business_name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    format!(
        "{}-{}-to-{}",
        if slug.is_empty() { "report" } else { &slug },
        d.from.with_timezone(&tz).format("%Y-%m-%d"),
        (d.to - Duration::seconds(1))
            .with_timezone(&tz)
            .format("%Y-%m-%d")
    )
}

/// Last calendar month in the client's time zone, as a UTC range and a "2026-12" label.
pub fn last_month(tenant: &Tenant, now: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>, String) {
    let tz: Tz = tenant
        .timezone
        .parse()
        .unwrap_or(chrono_tz::America::New_York);
    let today = now.with_timezone(&tz).date_naive();
    let first_this = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap();
    let first_last = first_this
        .pred_opt()
        .map(|d| NaiveDate::from_ymd_opt(d.year(), d.month(), 1).unwrap())
        .unwrap();
    let at = |d: NaiveDate| {
        tz.from_local_datetime(&d.and_hms_opt(0, 0, 0).unwrap())
            .earliest()
            .map(|x| x.with_timezone(&Utc))
            .unwrap_or_else(|| Utc.from_utc_datetime(&d.and_hms_opt(0, 0, 0).unwrap()))
    };
    (
        at(first_last),
        at(first_this),
        first_last.format("%Y-%m").to_string(),
    )
}

fn headline(s: &PortalSettings, t: &Totals) -> String {
    let mut parts = vec![];
    if s.shows("missed_calls") {
        parts.push(format!("{} missed calls", t.missed_calls));
    }
    if s.shows("replied") {
        parts.push(format!("{} people replied", t.people_replied));
    }
    if s.shows("booked") {
        parts.push(format!("{} appointments booked", t.booked));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" In short: {}.", parts.join(", "))
    }
}

/// Sends last month's report to every client login that wants one, on the agency's report day.
/// Call once a day (or more; each login gets each month's report once). Returns how many went out.
pub async fn send_monthly(ps: &PortalServices) -> Result<usize> {
    if !ps.cs.svc.switches.is_on(Feature::AgencyPortal) {
        return Ok(0);
    }
    let now = ps.now();
    let mut sent = 0;
    for mut u in ps.store.report_users().await? {
        if ps.billing.plan(&u.agency_id).await?.is_none() {
            continue;
        }
        let Some(tenant) = ps.cs.svc.store.get_tenant(&u.tenant_id).await? else {
            continue;
        };
        if tenant.agency_id.as_deref() != Some(u.agency_id.as_str()) {
            continue;
        }
        let s = ps.settings(&u.agency_id).await?;
        let tz: Tz = tenant
            .timezone
            .parse()
            .unwrap_or(chrono_tz::America::New_York);
        if now.with_timezone(&tz).day() < s.monthly_report_day {
            continue;
        }
        let (from, to, label) = last_month(&tenant, now);
        if u.last_report.as_deref() == Some(label.as_str()) {
            continue;
        }
        let d = client_dashboard(&ps.cs, &s, &tenant, from, to).await?;
        let stem = file_stem(&tenant, &d);
        let full = analytics::dashboard(&ps.cs, Some(&tenant), from, to)
            .await?
            .totals;
        let month = from.with_timezone(&tz).format("%B %Y");
        let text = format!(
            "Hi {},\n\nHere is your report for {month}.{} The full report is attached as a PDF and a spreadsheet, and your dashboard has more.\n\n{}",
            if u.name.is_empty() { "there" } else { &u.name },
            headline(&s, &full),
            s.display_name
        ) + &super::powered_line(&s);
        let email = PortalEmail {
            to: u.email.clone(),
            from_name: s.from_name(),
            reply_to: s.support_email.clone(),
            subject: format!("{} report for {month}", d.business_name),
            text,
            attachments: vec![
                (
                    format!("{stem}.pdf"),
                    "application/pdf".into(),
                    to_pdf(&s, &tenant, &d),
                ),
                (
                    format!("{stem}.csv"),
                    "text/csv".into(),
                    to_csv(&s, &tenant, &d).into_bytes(),
                ),
            ],
        };
        match ps.mailer.send(email).await {
            Ok(()) => {
                u.last_report = Some(label);
                ps.store.save_user(&u).await?;
                sent += 1;
                if s.notify.report_copy {
                    if let Some(a) = s.notify.alert_email.clone() {
                        let _ = ps
                            .mailer
                            .send(PortalEmail {
                                to: a,
                                from_name: s.from_name(),
                                reply_to: None,
                                subject: format!("Sent: {} report for {month}", d.business_name),
                                text: format!("The {month} report went to {}.", u.email),
                                attachments: vec![],
                            })
                            .await;
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "monthly report not sent"),
        }
    }
    Ok(sent)
}
