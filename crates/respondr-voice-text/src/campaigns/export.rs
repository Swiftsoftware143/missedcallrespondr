//! Template downloads: Word (.docx, laid out like David's "SMS Campaign Flow" doc), plain text,
//! and JSON (which the admin can also upload back as a custom template). The .docx is written
//! by hand (a small stored zip with three XML parts), so no extra crate is needed.

use super::flow::{Flow, NodeKind};
use super::*;

pub fn to_json(t: &Template) -> String {
    serde_json::to_string_pretty(t).unwrap_or_default()
}

/// The flow in plain words, one step per line, in the order a caller meets them.
pub fn steps_in_words(f: &Flow) -> Vec<String> {
    let mut out = vec![];
    let mut seen = std::collections::HashSet::new();
    // Depth first, so each branch reads straight through before the next one.
    let mut stack = vec![];
    if let Some(s) = f.start() {
        stack.push(s.id.clone());
    }
    while let Some(id) = stack.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        let Some(n) = f.node(&id) else { continue };
        let name = n
            .label
            .clone()
            .unwrap_or_else(|| n.kind.type_name().replace('_', " "));
        let what = match &n.kind {
            NodeKind::Start => format!("Starts when {}.", match f.trigger {
                super::flow::Trigger::InboundCall => "someone calls and Respondr answers",
                super::flow::Trigger::MissedCall => "a call is missed",
                super::flow::Trigger::InboundText => "someone texts the number first",
                super::flow::Trigger::Script => "the add-on uses it",
            }),
            NodeKind::PlayRecording { text, audio_url } => match audio_url {
                Some(u) if !u.is_empty() => format!("Plays the recording {u}."),
                _ => format!("Says: \"{text}\""),
            },
            NodeKind::Menu { prompt, digits, timeout_secs } => format!("Says: \"{prompt}\" Waits {timeout_secs} seconds for key {}.", digits.join(", ")),
            NodeKind::CaptureVoicemail { prompt, max_secs } => format!("Says: \"{prompt}\" Then records up to {max_secs} seconds."),
            NodeKind::SendSms { text, .. } => format!("Texts: \"{text}\""),
            NodeKind::WaitForReply { wait_hours, .. } => format!("Waits up to {wait_hours} hours for a reply and reads it as YES, NO or something else."),
            NodeKind::SplitTest { routes, .. } => format!("Splits people: {}.", routes.iter().map(|r| format!("{} {}%", r.port.to_uppercase(), r.weight * 100 / routes.iter().map(|x| x.weight).sum::<u32>().max(1))).collect::<Vec<_>>().join(", ")),
            NodeKind::Schedule { branches } => format!("Checks the time: {}, otherwise the other way.", branches.iter().map(|b| b.port.clone()).collect::<Vec<_>>().join(", ")),
            NodeKind::OfferTimes { intro } => format!("Texts: \"{intro}\" with the next three open times from the CoreSwift calendar (reply 1, 2 or 3 books)."),
            NodeKind::SendBookingLink { text } => format!("Texts: \"{text}\""),
            NodeKind::OfferCallback { .. } => "Asks the team to call back (and books an automatic callback when that add-on is on).".into(),
            NodeKind::NotifyOwner { text } => format!("Texts the owner: \"{text}\""),
            NodeKind::OwnerSummary { text } => format!("Adds to the owner's daily summary: \"{text}\""),
            NodeKind::CloseLead { .. } => "Closes the lead (kept on record): no more automatic texts. If they text back later, the lead reopens.".into(),
            NodeKind::Receptionist => "Hands the call to the voice receptionist.".into(),
            NodeKind::Transfer { .. } => "Transfers the call to the owner.".into(),
            NodeKind::Wait { minutes } => format!("Waits {minutes} minutes."),
            NodeKind::Hangup => "Hangs up.".into(),
            NodeKind::End => "Ends.".into(),
        };
        let exits: Vec<String> = f
            .edges
            .iter()
            .filter(|e| e.from == id)
            .map(|e| {
                format!(
                    "{} goes to {}",
                    e.port,
                    f.node(&e.to)
                        .and_then(|n| n.label.clone())
                        .unwrap_or_else(|| e.to.clone())
                )
            })
            .collect();
        let exits = if exits.len() > 1 {
            format!(" ({})", exits.join("; "))
        } else {
            String::new()
        };
        out.push(format!("{name}: {what}{exits}"));
        let mut kids: Vec<String> = f
            .edges
            .iter()
            .filter(|e| e.from == id)
            .map(|e| e.to.clone())
            .collect();
        kids.reverse();
        stack.extend(kids);
    }
    out
}

pub fn to_text(t: &Template) -> String {
    let mut s = format!(
        "{}\n{}\n\n{}\n\n",
        t.name,
        "=".repeat(t.name.chars().count()),
        t.summary
    );
    s.push_str(&format!(
        "Strategy: {}\nLead: {:?}\nGood for: {}\n",
        t.labels.strategy,
        t.labels.temperature,
        t.labels.good_for.join(", ")
    ));
    if !t.labels.we_use_it_for.is_empty() {
        s.push_str(&format!(
            "We use it for: {}\n",
            t.labels.we_use_it_for.join(", ")
        ));
    }
    if let Some(a) = &t.add_on {
        s.push_str(&format!("Add-on: {a}\n"));
    }
    s.push_str("\nSCRIPT\n------\n");
    for p in &t.script {
        s.push_str(&format!(
            "\n{} ({})\n{}\n",
            p.title,
            if p.spoken {
                "spoken or recorded"
            } else {
                "text message"
            },
            p.text
        ));
        if let Some(n) = &p.note {
            s.push_str(&format!("Note: {n}\n"));
        }
    }
    if let Some(f) = &t.flow {
        s.push_str("\nFLOW\n----\n");
        for (i, line) in steps_in_words(f).iter().enumerate() {
            s.push_str(&format!("{}. {line}\n", i + 1));
        }
    }
    if !t.to_confirm.is_empty() {
        s.push_str("\nTO CONFIRM\n----------\n");
        for c in &t.to_confirm {
            s.push_str(&format!("- {c}\n"));
        }
    }
    s.push_str("\nPlaceholders like {business} are filled from the client's account.\n");
    s
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn para(text: &str, style: Option<&str>, bold: bool) -> String {
    let ppr = style
        .map(|s| format!("<w:pPr><w:pStyle w:val=\"{s}\"/></w:pPr>"))
        .unwrap_or_default();
    let rpr = if bold { "<w:rPr><w:b/></w:rPr>" } else { "" };
    let runs: Vec<String> = text
        .split('\n')
        .map(|l| {
            format!(
                "<w:r>{rpr}<w:t xml:space=\"preserve\">{}</w:t></w:r>",
                esc(l)
            )
        })
        .collect();
    format!("<w:p>{ppr}{}</w:p>", runs.join("<w:r><w:br/></w:r>"))
}

/// A Word document with the same sections as the text download.
pub fn to_docx(t: &Template) -> Vec<u8> {
    let mut body = String::new();
    body.push_str(&para(&t.name, Some("Title"), false));
    body.push_str(&para(&t.summary, None, false));
    body.push_str(&para("Labels", Some("Heading1"), false));
    body.push_str(&para(
        &format!("Strategy: {}", t.labels.strategy),
        None,
        false,
    ));
    body.push_str(&para(
        &format!("Lead: {:?}", t.labels.temperature),
        None,
        false,
    ));
    body.push_str(&para(
        &format!("Good for: {}", t.labels.good_for.join(", ")),
        None,
        false,
    ));
    if !t.labels.we_use_it_for.is_empty() {
        body.push_str(&para(
            &format!("We use it for: {}", t.labels.we_use_it_for.join(", ")),
            None,
            false,
        ));
    }
    if let Some(a) = &t.add_on {
        body.push_str(&para(&format!("Add-on: {a}"), None, false));
    }
    body.push_str(&para("Script", Some("Heading1"), false));
    for p in &t.script {
        body.push_str(&para(
            &format!(
                "{} ({})",
                p.title,
                if p.spoken {
                    "spoken or recorded"
                } else {
                    "text message"
                }
            ),
            Some("Heading2"),
            false,
        ));
        body.push_str(&para(&p.text, None, false));
        if let Some(n) = &p.note {
            body.push_str(&para(&format!("Note: {n}"), None, false));
        }
    }
    if let Some(f) = &t.flow {
        body.push_str(&para("Flow", Some("Heading1"), false));
        for (i, line) in steps_in_words(f).iter().enumerate() {
            body.push_str(&para(&format!("{}. {line}", i + 1), None, false));
        }
    }
    if !t.to_confirm.is_empty() {
        body.push_str(&para("Status: to confirm", Some("Heading1"), false));
        for c in &t.to_confirm {
            body.push_str(&para(c, None, true));
        }
    }
    let doc = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body>{body}<w:sectPr><w:pgSz w:w=\"12240\" w:h=\"15840\"/><w:pgMar w:top=\"1440\" w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\" w:header=\"720\" w:footer=\"720\" w:gutter=\"0\"/></w:sectPr></w:body></w:document>"
    );
    let styles = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri"/><w:sz w:val="22"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after="120"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style><w:style w:type="paragraph" w:styleId="Title"><w:name w:val="Title"/><w:basedOn w:val="Normal"/><w:pPr><w:spacing w:after="240"/></w:pPr><w:rPr><w:b/><w:sz w:val="40"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:basedOn w:val="Normal"/><w:pPr><w:keepNext/><w:spacing w:before="240" w:after="120"/><w:outlineLvl w:val="0"/></w:pPr><w:rPr><w:b/><w:sz w:val="30"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Heading2"><w:name w:val="heading 2"/><w:basedOn w:val="Normal"/><w:pPr><w:keepNext/><w:spacing w:before="160" w:after="60"/><w:outlineLvl w:val="1"/></w:pPr><w:rPr><w:b/><w:sz w:val="24"/></w:rPr></w:style></w:styles>"#;
    let types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/></Types>"#;
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;
    zip_stored(&[
        ("[Content_Types].xml", types.as_bytes()),
        ("_rels/.rels", rels.as_bytes()),
        ("word/document.xml", doc.as_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes()),
        ("word/styles.xml", styles.as_bytes()),
    ])
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for b in data {
        c ^= *b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xEDB8_8320
            } else {
                c >> 1
            };
        }
    }
    !c
}

/// A zip with no compression (method 0), which every Word version reads.
fn zip_stored(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = vec![];
    let mut central = vec![];
    for (name, data) in files {
        let crc = crc32(data);
        let off = out.len() as u32;
        let n = name.as_bytes();
        let sz = data.len() as u32;
        let header = |sig: u32, central_dir: bool| {
            let mut h = vec![];
            h.extend(sig.to_le_bytes());
            if central_dir {
                h.extend(20u16.to_le_bytes()); // made by
            }
            h.extend(20u16.to_le_bytes()); // version needed
            h.extend(0u16.to_le_bytes()); // flags
            h.extend(0u16.to_le_bytes()); // stored
            h.extend(0u16.to_le_bytes()); // time
            h.extend(0x5A21u16.to_le_bytes()); // date (2025-01-01)
            h.extend(crc.to_le_bytes());
            h.extend(sz.to_le_bytes());
            h.extend(sz.to_le_bytes());
            h.extend((n.len() as u16).to_le_bytes());
            h.extend(0u16.to_le_bytes()); // extra
            if central_dir {
                h.extend(0u16.to_le_bytes()); // comment
                h.extend(0u16.to_le_bytes()); // disk
                h.extend(0u16.to_le_bytes()); // internal attrs
                h.extend(0u32.to_le_bytes()); // external attrs
                h.extend(off.to_le_bytes());
            }
            h.extend(n);
            h
        };
        out.extend(header(0x0403_4b50, false));
        out.extend(*data);
        central.extend(header(0x0201_4b50, true));
    }
    let cd_off = out.len() as u32;
    let cd_len = central.len() as u32;
    out.extend(central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0u8; 4]);
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((files.len() as u16).to_le_bytes());
    out.extend(cd_len.to_le_bytes());
    out.extend(cd_off.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloads() {
        let t = super::super::library::builtins()
            .into_iter()
            .next()
            .unwrap();
        let txt = to_text(&t);
        assert!(
            txt.contains("SCRIPT")
                && txt.contains("FLOW")
                && txt.contains("press 1")
                && !txt.contains("TO CONFIRM")
                && txt.contains("daily summary")
        );
        let back: Template = serde_json::from_str(&to_json(&t)).unwrap();
        assert_eq!(back, t);
        let d = to_docx(&t);
        assert_eq!(&d[..4], b"PK\x03\x04");
        assert!(d.windows(17).any(|w| w == b"word/document.xml"));
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}
