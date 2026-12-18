//! Reports from end to end: what a crawl and the DNS lookups note about a
//! site, the one email that is made of the reports of all sites, and how it
//! leaves: handed to sendmail, or through a mail server.

mod common;

use common::TestApp;
use common::crawl::Crawl;
use common::fixture_site::Reply;
use nachtwache::config::{Config, SmtpTls};
use nachtwache::dns::{self, Observation};
use nachtwache::report;
use nachtwache::report::mail::Mailer;
use nachtwache::report::text::Mail;
use nachtwache::time;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

/// Closes the reports as the daily task does. Every call is a later "day",
/// so the reports of two calls can be told apart.
async fn close(app: &TestApp, day: i64) -> Mail {
    report::close(&app.state.db, time::now() + day * 86_400)
        .await
        .unwrap()
        .expect("an email")
}

/// Whether the email of a day has nothing new in it.
async fn nothing_new(app: &TestApp, day: i64) -> bool {
    close(app, day)
        .await
        .subject
        .starts_with("nachtwache: nothing new, ")
}

#[tokio::test]
async fn a_day_without_anything_new_has_an_email_with_the_numbers() {
    let app = TestApp::new().await;
    // Without a site there is nothing to write about.
    assert_eq!(
        report::close(&app.state.db, time::now()).await.unwrap(),
        None
    );

    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/"]);
    crawl.web.page("/a/", "A", &[]);
    crawl.run().await;

    let mail = close(&crawl.app, 1).await;
    assert_eq!(
        mail.subject,
        "nachtwache: nothing new, 0 errors and 0 warnings open"
    );
    assert_eq!(
        mail.body,
        "Nothing new on 1 site:\n  1 without errors and warnings\n\n\
         All 1 site: 2 pages, 0 errors, 0 warnings.\n"
    );
    // The next day as well, though nothing was noted in between.
    assert_eq!(close(&crawl.app, 2).await, mail);
}

#[tokio::test]
async fn new_problems_and_gone_pages_are_reported_once() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/", "/b/", "/c/"]);
    crawl.web.page("/a/", "A", &[]);
    crawl.web.page("/b/", "B", &["/b/deep/"]);
    crawl.web.page("/b/deep/", "Deep", &[]);
    crawl.web.page("/c/", "C", &[]);
    crawl.run().await;
    assert!(nothing_new(&crawl.app, 1).await);

    // /a/ breaks, and the link to /b/ goes, and with it what hangs on /b/.
    crawl.web.remove("/a/");
    crawl.web.page("/", "Start", &["/a/", "/c/"]);
    crawl.rerun().await;

    let mail = close(&crawl.app, 2).await;
    assert_eq!(
        mail.subject,
        format!(
            "nachtwache: 2 new errors, 1 page gone on {}",
            crawl.site().await["name"].as_str().unwrap()
        )
    );
    let body = mail.body;
    // Two pages fewer than yesterday: /b/ and /b/deep/.
    assert!(
        body.contains("\n  3 pages (-2), 2 errors (+2), 0 warnings\n"),
        "{body}"
    );
    assert!(body.contains("\n  New issues: 2 errors\n"), "{body}");
    assert!(body.contains("    error    /a/  not_found: "), "{body}");
    assert!(body.contains("    error    /  broken_link: "), "{body}");
    // Only the page whose link is gone, not what was found through it.
    assert!(body.contains("\n  Pages gone: 1\n    /b/  (B)\n"), "{body}");
    assert!(!body.contains("/b/deep/"), "{body}");
    assert!(
        body.ends_with("\nAll 1 site: 3 pages, 2 errors, 0 warnings.\n"),
        "{body}"
    );

    // The same problems the next day are nothing new: only the numbers.
    crawl.rerun().await;
    let mail = close(&crawl.app, 3).await;
    assert_eq!(
        mail.subject,
        "nachtwache: nothing new, 2 errors and 0 warnings open"
    );
    assert!(
        mail.body.starts_with("Nothing new on 1 site:\n  "),
        "{}",
        mail.body
    );
    assert!(
        mail.body.contains(": 2 errors, 0 warnings\n"),
        "{}",
        mail.body
    );
}

#[tokio::test]
async fn ignored_and_solved_problems_are_left_out() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/", "/b/"]);
    crawl.web.page("/a/", "A", &[]);
    crawl.web.page("/b/", "B", &[]);
    for rule in [
        json!({ "kind": "http_4xx", "path": "/a/" }),
        json!({ "kind": "broken_link", "path": "/" }),
    ] {
        let (status, body) = crawl.app.post(&crawl.url("/ignore-rules"), rule).await;
        assert!(status.is_success(), "{body}");
    }
    crawl.run().await;

    // An ignored issue is not noted; one that is solved before the email
    // goes out is not listed.
    crawl.web.set("/a/", Reply::status(418));
    crawl.web.set("/b/", Reply::status(418));
    crawl.rerun().await;
    crawl.web.page("/b/", "B", &[]);
    crawl.rerun().await;

    assert!(nothing_new(&crawl.app, 1).await);
}

#[tokio::test]
async fn a_page_the_sitemap_still_lists_is_not_gone() {
    let crawl = Crawl::new().await;
    crawl.web.page("/", "Start", &["/a/", "/b/"]);
    crawl.web.page("/a/", "A", &[]);
    crawl.web.page("/b/", "B", &[]);
    crawl.run().await;
    close(&crawl.app, 1).await;

    // As for a record that is not in this week's sample: listed, not crawled.
    sqlx::query("UPDATE pages SET in_sitemap = 1 WHERE path = '/a/'")
        .execute(&crawl.app.state.db)
        .await
        .unwrap();
    crawl.web.page("/", "Start", &[]);
    crawl.next_day().await;
    // The next crawl, with the sitemaps counting as read: reading them would
    // find none and take the mark off again.
    let mut conn = crawl.app.state.db.acquire().await.unwrap();
    nachtwache::crawl::begin(&mut conn, crawl.site_id, time::now())
        .await
        .unwrap();
    sqlx::query("UPDATE sites SET sitemap_checked_at = unixepoch()")
        .execute(&mut *conn)
        .await
        .unwrap();
    drop(conn);
    crawl.run().await;
    assert_eq!(crawl.paths().await, ["/"]);

    let body = close(&crawl.app, 2).await.body;
    assert!(body.contains("\n  Pages gone: 1\n    /b/  (B)\n"), "{body}");
}

#[tokio::test]
async fn dns_changes_are_reported() {
    let app = TestApp::new().await;
    let id = app.create_site("www.example.org").await;
    let seen = |values: &[&str]| Observation {
        name: "example.org".to_owned(),
        record_type: "TXT",
        values: values.iter().map(|value| (*value).to_owned()).collect(),
    };

    // The first lookup is the starting point and nothing to report.
    dns::store(&app.state.db, id, &[seen(&["v=spf1 -all"])], 2_000, 1_000)
        .await
        .unwrap();
    assert!(nothing_new(&app, 1).await);

    dns::store(&app.state.db, id, &[seen(&["v=spf1 ~all"])], 3_000, 2_000)
        .await
        .unwrap();
    let mail = close(&app, 2).await;
    assert_eq!(mail.subject, "nachtwache: 1 DNS change on www.example.org");
    assert!(
        mail.body.contains(
            "  DNS changes: 1\n    example.org TXT: removed \"v=spf1 -all\"; added \"v=spf1 ~all\"\n"
        ),
        "{}",
        mail.body
    );
}

/// The email is handed to a stand-in for `sendmail` that writes down how it
/// was called and what it was given.
#[cfg(unix)]
#[tokio::test]
async fn the_email_is_handed_to_sendmail() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let sendmail = dir.path().join("sendmail");
    let received = dir.path().join("received");
    std::fs::write(
        &sendmail,
        format!(
            "#!/bin/sh\n{{ echo \"args: $*\"; cat; }} > '{}'\n",
            received.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&sendmail, std::fs::Permissions::from_mode(0o755)).unwrap();

    let config = Config {
        report_sender: Some("nachtwache <nachtwache@example.org>".to_owned()),
        report_recipients: vec!["a@example.org".to_owned(), "b@example.org".to_owned()],
        sendmail_path: sendmail,
        ..Config::default()
    };
    let mailer = Mailer::from_config(&config).unwrap().expect("a mailer");
    let mail = Mail {
        subject: "nachtwache: 1 new error on example.org".to_owned(),
        body: "https://example.org\n  New issues: 1 error\n".to_owned(),
    };
    mailer.send(&mail).await.unwrap();

    let received = std::fs::read_to_string(&received).unwrap();
    assert!(
        received.starts_with("args: -i -f nachtwache@example.org -- a@example.org b@example.org\n"),
        "{received}"
    );
    assert!(
        received.contains("From: nachtwache <nachtwache@example.org>"),
        "{received}"
    );
    assert!(
        received.contains("Subject: nachtwache: 1 new error on example.org"),
        "{received}"
    );
    assert!(received.contains("New issues: 1 error"), "{received}");
}

/// A mail server that takes one email and hands out what it was sent.
async fn mail_server() -> (u16, tokio::task::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let received = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        let mut received = String::new();
        let mut in_data = false;
        write.write_all(b"220 test ESMTP\r\n").await.unwrap();
        while let Some(line) = lines.next_line().await.unwrap() {
            received.push_str(&line);
            received.push('\n');
            let reply: &[u8] = if in_data {
                if line != "." {
                    continue;
                }
                in_data = false;
                b"250 OK\r\n"
            } else if line.starts_with("DATA") {
                in_data = true;
                b"354 go on\r\n"
            } else if line.starts_with("QUIT") {
                write.write_all(b"221 bye\r\n").await.unwrap();
                break;
            } else {
                b"250 OK\r\n"
            };
            write.write_all(reply).await.unwrap();
        }
        received
    });
    (port, received)
}

#[tokio::test]
async fn with_a_mail_server_the_email_goes_through_smtp() {
    let (port, received) = mail_server().await;
    let config = Config {
        report_sender: Some("nachtwache <nachtwache@example.org>".to_owned()),
        report_recipients: vec!["a@example.org".to_owned(), "b@example.org".to_owned()],
        smtp_host: Some("127.0.0.1".to_owned()),
        smtp_port: Some(port),
        smtp_tls: SmtpTls::None,
        // Not looked at when a mail server is named.
        sendmail_path: "/no/such/sendmail".into(),
        ..Config::default()
    };
    let mailer = Mailer::from_config(&config).unwrap().expect("a mailer");
    let mail = Mail {
        subject: "nachtwache: 1 new error on example.org".to_owned(),
        body: "https://example.org\n  New issues: 1 error\n".to_owned(),
    };
    mailer.send(&mail).await.unwrap();
    drop(mailer);

    let received = received.await.unwrap();
    assert!(
        received.contains("MAIL FROM:<nachtwache@example.org>"),
        "{received}"
    );
    assert!(received.contains("RCPT TO:<a@example.org>"), "{received}");
    assert!(received.contains("RCPT TO:<b@example.org>"), "{received}");
    assert!(
        received.contains("Subject: nachtwache: 1 new error on example.org"),
        "{received}"
    );
    assert!(received.contains("New issues: 1 error"), "{received}");
}

#[tokio::test]
async fn the_api_shows_the_settings_and_the_length_of_the_password() {
    let app = TestApp::with_config(|config| {
        config.report_sender = Some("nachtwache <nachtwache@example.org>".to_owned());
        config.report_recipients = vec!["a@example.org".to_owned()];
        config.report_time = "8:00".to_owned();
        config.smtp_host = Some("smtp.example.org".to_owned());
        config.smtp_tls = SmtpTls::Tls;
        config.smtp_username = Some("user".to_owned());
        config.smtp_password = Some("s3cret-päss".to_owned());
    })
    .await;

    let (status, body) = app.get("/api/v1/report").await;
    assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], true);
    assert_eq!(body["problem"], json!(null));
    assert_eq!(body["sender"], "nachtwache <nachtwache@example.org>");
    assert_eq!(body["recipients"], json!(["a@example.org"]));
    assert_eq!(body["time"], "8:00");
    assert_eq!(body["timezone"], "Europe/Berlin");
    assert!(body["next_report_at"].is_string(), "{body}");
    assert_eq!(body["transport"], "smtp");
    assert_eq!(
        body["smtp"],
        json!({
            "host": "smtp.example.org",
            "port": 465,
            "tls": "tls",
            "username": "user",
            "password_length": 11,
        })
    );
    // The password itself is nowhere in the answer.
    assert!(!body.to_string().contains("s3cret"), "{body}");

    // It is not for everyone.
    let (status, _) = app
        .send(axum::http::Method::GET, "/api/v1/report", None, None)
        .await;
    assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_api_says_why_no_email_goes_out() {
    let app = TestApp::new().await;
    let (_, body) = app.get("/api/v1/report").await;
    assert_eq!(body["enabled"], false);
    assert_eq!(body["problem"], "No sender is set (report_sender).");
    assert_eq!(body["transport"], "sendmail");
    assert_eq!(body["smtp"]["password_length"], json!(null));

    let (status, body) = app.post_empty("/api/v1/report/test").await;
    assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    assert_eq!(body["sent"], false);
    assert!(
        body["error"].as_str().unwrap().contains("no sender"),
        "{body}"
    );
}

#[tokio::test]
async fn a_test_email_goes_out_or_says_what_went_wrong() {
    let (port, received) = mail_server().await;
    let app = TestApp::with_config(|config| {
        config.report_sender = Some("nachtwache@example.org".to_owned());
        config.report_recipients = vec!["a@example.org".to_owned()];
        config.smtp_host = Some("127.0.0.1".to_owned());
        config.smtp_port = Some(port);
        config.smtp_tls = SmtpTls::None;
    })
    .await;

    let (status, body) = app.post_empty("/api/v1/report/test").await;
    assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "sent": true, "error": null }));
    let received = received.await.unwrap();
    assert!(received.contains("RCPT TO:<a@example.org>"), "{received}");
    assert!(
        received.contains("Subject: nachtwache: test email"),
        "{received}"
    );

    // The mail server is gone now: the answer carries the reason.
    let (status, body) = app.post_empty("/api/v1/report/test").await;
    assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    assert_eq!(body["sent"], false);
    let error = body["error"].as_str().unwrap();
    assert!(
        error.starts_with("the mail server did not take the email: "),
        "{error}"
    );
    assert!(error.len() > 45, "{error}");
}

#[test]
fn without_a_sender_or_a_recipient_no_email_goes_out() {
    let sender_only = Config {
        report_sender: Some("nachtwache@example.org".to_owned()),
        ..Config::default()
    };
    assert!(Mailer::from_config(&sender_only).unwrap().is_none());
    let recipient_only = Config {
        report_recipients: vec!["a@example.org".to_owned()],
        ..Config::default()
    };
    assert!(Mailer::from_config(&recipient_only).unwrap().is_none());
}
