//! M2-10 integration tests: the cookie jar end to end through
//! the HTTP client (store from `Set-Cookie`, send on the wire,
//! partitioned contexts).

mod common;

use common::{loopback_client, ok, start};
use spiral_context::Origin;
use spiral_core::Url;
use spiral_network::policy::{CspFetchKind, ResponseSecurityHeaders};
use spiral_network::{Client, SecurityContext};

fn cookie_echo(req: &common::RecordedRequest) -> String {
    match req.header("cookie") {
        Some(value) => ok(value),
        None => ok("none"),
    }
}

#[tokio::test]
async fn server_cookie_is_stored_and_sent_back() {
    let server = start(|req| match req.path.as_str() {
        "/set" => {
            "HTTP/1.1 200 OK\r\nSet-Cookie: sid=abc123; Path=/\r\nContent-Length: 2\r\n\r\nok"
                .to_string()
        }
        "/echo" => cookie_echo(req),
        _ => ok("unexpected"),
    });
    let client = loopback_client();
    client
        .get(&format!("{}/set", server.base()))
        .await
        .expect("set");
    assert_eq!(client.cookie_count(), 1);
    let echoed = client
        .get(&format!("{}/echo", server.base()))
        .await
        .expect("echo");
    assert_eq!(echoed.body, b"sid=abc123");
    assert_eq!(server.requests()[1].header("cookie"), Some("sid=abc123"));
}

#[tokio::test]
async fn expired_cookie_deletes_stored_value() {
    let server = start(|req| {
        match req.path.as_str() {
        "/set" => "HTTP/1.1 200 OK\r\nSet-Cookie: sid=abc; Path=/; Max-Age=3600\r\nContent-Length: 2\r\n\r\nok".to_string(),
        "/clear" => "HTTP/1.1 200 OK\r\nSet-Cookie: sid=gone; Path=/; Max-Age=0\r\nContent-Length: 2\r\n\r\nok".to_string(),
        "/echo" => cookie_echo(req),
        _ => ok("unexpected"),
    }
    });
    let client = loopback_client();
    let base = server.base();
    client.get(&format!("{base}/set")).await.unwrap();
    assert_eq!(client.cookie_count(), 1);
    client.get(&format!("{base}/clear")).await.unwrap();
    assert_eq!(client.cookie_count(), 0);
    let echoed = client.get(&format!("{base}/echo")).await.unwrap();
    assert_eq!(echoed.body, b"none");
}

#[tokio::test]
async fn secure_cookie_over_loopback_http_is_kept_and_sent() {
    // Loopback http is a secure transport for cookies
    // (potentially-trustworthy origin), so a Secure cookie set by
    // the loopback server is stored — and sent back over the same
    // loopback transport.
    let server = start(|req| match req.path.as_str() {
        "/set" => {
            "HTTP/1.1 200 OK\r\nSet-Cookie: sec=1; Path=/; Secure\r\nContent-Length: 2\r\n\r\nok"
                .to_string()
        }
        "/echo" => cookie_echo(req),
        _ => ok("unexpected"),
    });
    let client = loopback_client();
    let base = server.base();
    client.get(&format!("{base}/set")).await.unwrap();
    let echoed = client.get(&format!("{base}/echo")).await.unwrap();
    assert_eq!(echoed.body, b"sec=1");
}

#[tokio::test]
async fn clear_cookies_empties_jar() {
    let server = start(|req| {
        match req.path.as_str() {
        "/set" => "HTTP/1.1 200 OK\r\nSet-Cookie: a=1; Path=/\r\nSet-Cookie: b=2; Path=/\r\nContent-Length: 2\r\n\r\nok".to_string(),
        "/echo" => cookie_echo(req),
        _ => ok("unexpected"),
    }
    });
    let client = loopback_client();
    let base = server.base();
    client.get(&format!("{base}/set")).await.unwrap();
    // Two Set-Cookie headers on one response both land (the raw
    // header list, not the collapsed map, feeds the jar).
    assert_eq!(client.cookie_count(), 2);
    let echoed = client.get(&format!("{base}/echo")).await.unwrap();
    let text = String::from_utf8_lossy(&echoed.body).into_owned();
    assert!(text.contains("a=1") && text.contains("b=2"), "{text}");
    client.clear_cookies();
    assert_eq!(client.cookie_count(), 0);
}

#[tokio::test]
async fn partitioned_context_isolates_cookies_by_top_site() {
    let server = start(|req| {
        match req.path.as_str() {
        "/set-plain" => {
            "HTTP/1.1 200 OK\r\nSet-Cookie: plain=1; Path=/\r\nContent-Length: 2\r\n\r\nok"
                .to_string()
        }
        "/set-chip" => {
            "HTTP/1.1 200 OK\r\nSet-Cookie: chip=1; Path=/; Secure; Partitioned; SameSite=None\r\nContent-Length: 2\r\n\r\nok"
                .to_string()
        }
        "/echo" => cookie_echo(req),
        _ => ok("unexpected"),
    }
    });
    let base = server.base();

    // Third-party context under news.example: the unpartitioned
    // cookie is blocked, the CHIPS cookie is stored partitioned.
    let mut under_news: Client<common::FixedResolver> = loopback_client();
    under_news.set_top_level_site(Some(Origin::parse("https://news.example/").expect("site")));
    under_news.get(&format!("{base}/set-plain")).await.unwrap();
    assert_eq!(
        under_news.cookie_count(),
        0,
        "unpartitioned third-party cookie blocked"
    );
    under_news.get(&format!("{base}/set-chip")).await.unwrap();
    assert_eq!(under_news.cookie_count(), 1);
    let echoed = under_news.get(&format!("{base}/echo")).await.unwrap();
    assert_eq!(echoed.body, b"chip=1");

    // The same origin under a different top site sees nothing.
    let mut under_blog: Client<common::FixedResolver> = loopback_client();
    under_blog.set_top_level_site(Some(Origin::parse("https://blog.example/").expect("site")));
    let echoed = under_blog.get(&format!("{base}/echo")).await.unwrap();
    assert_eq!(echoed.body, b"none");

    // First-party sees nothing of the partitioned cookie either.
    let first_party = loopback_client();
    let echoed = first_party.get(&format!("{base}/echo")).await.unwrap();
    assert_eq!(echoed.body, b"none");
}

fn document_context(document: &str) -> SecurityContext {
    document_context_with_kind(document, CspFetchKind::Img)
}

fn document_context_with_kind(document: &str, fetch_kind: CspFetchKind) -> SecurityContext {
    SecurityContext {
        document_url: Url::parse(document).expect("document url"),
        document_headers: ResponseSecurityHeaders::default(),
        is_navigation: false,
        fetch_kind,
        navigation_initiator: None,
    }
}

#[tokio::test]
async fn top_site_is_derived_from_document_context_via_psl() {
    // M3-07: with no caller-supplied top site, the client
    // derives it from the embedding document's security
    // context, PSL-reduced: sub-domains of one registrable
    // domain share a partition; a different registrable domain
    // (or a sibling tenant of a public suffix) does not.
    let server = start(|req| {
        match req.path.as_str() {
        "/set-chip" => {
            "HTTP/1.1 200 OK\r\nSet-Cookie: chip=1; Path=/; Secure; Partitioned; SameSite=None\r\nContent-Length: 2\r\n\r\nok"
                .to_string()
        }
        "/echo" => cookie_echo(req),
        _ => ok("unexpected"),
    }
    });
    let base = server.base();
    let client = loopback_client();

    // Embedded under news.example.com: the CHIPS cookie is
    // stored partitioned by site example.com.
    client.set_security_context(Some(document_context("http://news.example.com/page")));
    client.get(&format!("{base}/set-chip")).await.unwrap();
    assert_eq!(client.cookie_count(), 1);

    // Same registrable domain (different sub-domain) shares
    // the partition.
    client.set_security_context(Some(document_context("http://blog.example.com/other")));
    let echoed = client.get(&format!("{base}/echo")).await.unwrap();
    assert_eq!(
        echoed.body, b"chip=1",
        "same-site document shares the partition"
    );

    // A different registrable domain does not.
    client.set_security_context(Some(document_context("http://other.example.org/page")));
    let echoed = client.get(&format!("{base}/echo")).await.unwrap();
    assert_eq!(
        echoed.body, b"none",
        "cross-site document is partitioned away"
    );

    // Tenant of a private public suffix: a.github.io is its
    // own site, distinct from b.github.io.
    client.set_security_context(Some(document_context("http://a.github.io/page")));
    client.get(&format!("{base}/set-chip")).await.unwrap();
    let echoed = client.get(&format!("{base}/echo")).await.unwrap();
    assert_eq!(echoed.body, b"chip=1");
    client.set_security_context(Some(document_context("http://b.github.io/page")));
    let echoed = client.get(&format!("{base}/echo")).await.unwrap();
    assert_eq!(
        echoed.body, b"none",
        "sibling suffix tenant is another site"
    );
}

#[tokio::test]
async fn form_context_treats_target_as_first_party() {
    // Critical-review round 1: a form submission adopts the
    // response as the new top-level document, so the target
    // origin is first-party — its ordinary (unpartitioned)
    // cookies are stored and sent, not rejected as third-party
    // under the submitting document's derived site.
    let server = start(|req| {
        match req.path.as_str() {
        "/set-plain" => {
            "HTTP/1.1 200 OK\r\nSet-Cookie: sid=abc; Path=/\r\nContent-Length: 2\r\n\r\nok"
                .to_string()
        }
        "/set-strict" => {
            "HTTP/1.1 200 OK\r\nSet-Cookie: strict=1; Path=/; SameSite=Strict\r\nContent-Length: 2\r\n\r\nok"
                .to_string()
        }
        "/echo" => cookie_echo(req),
        _ => ok("unexpected"),
    }
    });
    let base = server.base();
    let client = loopback_client();
    client.set_security_context(Some(document_context_with_kind(
        "http://news.example.com/page",
        CspFetchKind::Form,
    )));

    client
        .post(&format!("{base}/set-plain"), b"user=x")
        .await
        .unwrap();
    assert_eq!(
        client.cookie_count(),
        1,
        "form target cookie must be stored first-party"
    );

    // Sent again under the same form context (the follow-up
    // submission/navigation), and recorded on the wire.
    let echoed = client.post(&format!("{base}/echo"), b"ping").await.unwrap();
    assert_eq!(echoed.body, b"sid=abc");
    assert_eq!(server.requests()[1].header("cookie"), Some("sid=abc"));

    // Critical-review round 2: first-party *storage* does not
    // make the cross-site form POST same-site for sending. A
    // Strict cookie set by the target is stored first-party
    // but withheld on the next cross-site form POST, while
    // the Lax-by-default cookie still rides the two-minute
    // top-level POST allowance.
    client
        .post(&format!("{base}/set-strict"), b"user=y")
        .await
        .unwrap();
    assert_eq!(client.cookie_count(), 2);
    let echoed = client.post(&format!("{base}/echo"), b"ping").await.unwrap();
    let text = String::from_utf8_lossy(&echoed.body).into_owned();
    assert!(text.contains("sid=abc"), "{text}");
    assert!(
        !text.contains("strict=1"),
        "Strict must be withheld cross-site: {text}"
    );
    assert_eq!(
        server.requests().last().and_then(|r| r.header("cookie")),
        Some("sid=abc")
    );
}

#[tokio::test]
async fn form_is_judged_against_submitting_page_not_explicit_top_site() {
    // M3-47: even with a caller-supplied top-level site
    // installed, a form submission adopts its response as the
    // new top-level document — storage is first-party and the
    // SameSite sending context is judged against the
    // submitting page, never the supplied site.
    let server = start(|req| {
        match req.path.as_str() {
        "/set-strict" => {
            "HTTP/1.1 200 OK\r\nSet-Cookie: strict=1; Path=/; SameSite=Strict\r\nContent-Length: 2\r\n\r\nok"
                .to_string()
        }
        "/echo" => cookie_echo(req),
        _ => ok("unexpected"),
    }
    });
    let base = server.base();
    let mut client = loopback_client();
    client.set_top_level_site(Some(
        Origin::parse("https://unrelated.example/").expect("top site"),
    ));
    // The submitting page is same-site (same origin) with the
    // target, so a Strict cookie must ride the follow-up form
    // POST — were the explicit top site used instead, the
    // submission would read cross-site and it would be withheld.
    client.set_security_context(Some(document_context_with_kind(
        &format!("{base}/page"),
        CspFetchKind::Form,
    )));

    client
        .post(&format!("{base}/set-strict"), b"user=x")
        .await
        .unwrap();
    assert_eq!(client.cookie_count(), 1, "form cookie stored");
    let echoed = client.post(&format!("{base}/echo"), b"ping").await.unwrap();
    assert_eq!(
        echoed.body, b"strict=1",
        "Strict cookie sent: form judged against the submitting page"
    );
}

#[tokio::test]
async fn navigation_from_another_site_withholds_strict_cookies() {
    // M3-49: the page that started a navigation decides whether
    // Strict cookies go, on every hop; Lax ones always do.
    let server = start(|req| {
        match req.path.as_str() {
        "/set" => "HTTP/1.1 200 OK\r\nSet-Cookie: strict=1; Path=/; SameSite=Strict\r\nSet-Cookie: lax=1; Path=/; SameSite=Lax\r\nContent-Length: 2\r\n\r\nok".to_string(),
        "/hop" => "HTTP/1.1 302 Found\r\nLocation: /echo\r\nContent-Length: 0\r\n\r\n".to_string(),
        "/echo" => cookie_echo(req),
        _ => ok("unexpected"),
    }
    });
    let base = server.base();
    let client = loopback_client();
    client.get(&format!("{base}/set")).await.unwrap();

    let same_site_page = format!("{base}/page");
    for (initiator, expected) in [
        (None, "strict=1; lax=1"),
        (Some(same_site_page.as_str()), "strict=1; lax=1"),
        (Some("http://news.example.com/page"), "lax=1"),
    ] {
        for path in ["/echo", "/hop"] {
            let url = format!("{base}{path}");
            let mut context =
                spiral_network::navigation_security_context(&Url::parse(&url).unwrap());
            context.navigation_initiator = initiator.map(|page| Url::parse(page).unwrap());
            client.set_security_context(Some(context));
            let echoed = client.get(&url).await.unwrap();
            assert_eq!(
                String::from_utf8_lossy(&echoed.body),
                expected,
                "{path} from {initiator:?}"
            );
        }
    }
}

#[tokio::test]
async fn each_redirect_hop_is_compared_with_the_starting_page() {
    // M3-49: a same-site first hop must not vouch for the site it
    // redirects to.
    let server = start(|req| {
        match req.path.as_str() {
        "/set" => "HTTP/1.1 200 OK\r\nSet-Cookie: strict=1; Path=/; SameSite=Strict\r\nSet-Cookie: lax=1; Path=/; SameSite=Lax\r\nContent-Length: 2\r\n\r\nok".to_string(),
        "/hop" => {
            let port = req.header("host").and_then(|h| h.rsplit(':').next()).unwrap_or("");
            common::redirect(&format!("http://shop.example:{port}/echo"))
        }
        "/echo" => cookie_echo(req),
        _ => ok("unexpected"),
    }
    });
    let base = server.base();
    let port = base.rsplit(':').next().unwrap();
    let client = loopback_client();
    client
        .get(&format!("http://shop.example:{port}/set"))
        .await
        .unwrap();

    let url = format!("http://news.example:{port}/hop");
    let mut context = spiral_network::navigation_security_context(&Url::parse(&url).unwrap());
    context.navigation_initiator = Some(Url::parse("http://news.example/page").unwrap());
    client.set_security_context(Some(context));
    let echoed = client.get(&url).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&echoed.body), "lax=1");
}
