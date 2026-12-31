//! The pages the browser itself draws when a site has none to show
//! (M3-59): why a load failed, and files Spiral cannot display.
//!
//! The renderer only reports what kind of failure it met. The words
//! are the browser's, and everything a site or renderer supplied is
//! escaped. A certificate failure offers no way past it.

use std::path::Path;

use spiral_core::{LoadFailure, Url};

use crate::downloads::{safe_filename, suggested_filename, DownloadError};
use crate::mcp::McpSessionError;

/// The keys that reload and save, as the user knows them.
const RELOAD: &str = if cfg!(target_os = "macos") {
    "Cmd+R"
} else {
    "Ctrl+R"
};
const SAVE: &str = if cfg!(target_os = "macos") {
    "Cmd+D"
} else {
    "Ctrl+D"
};

/// Longest host or file name printed in full.
const MAX_SHOWN: usize = 60;

/// Shorten the middle of `text`: the end of a host or file name is
/// what identifies it.
fn shorten(text: &str) -> String {
    let count = text.chars().count();
    if count <= MAX_SHOWN {
        return text.to_string();
    }
    let head: String = text.chars().take(15).collect();
    let tail: String = text.chars().skip(count - (MAX_SHOWN - 18)).collect();
    format!("{head}...{tail}")
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// A built-in page: a heading and its paragraphs.
fn page(heading: &str, paragraphs: &[String]) -> String {
    let mut html = format!(
        "<html><head><title>{0}</title></head><body style=\"padding: 48px\">\
         <h1 style=\"font-size: 28px\">{0}</h1>",
        escape(heading)
    );
    for paragraph in paragraphs {
        html.push_str("<p style=\"margin-top: 16px\">");
        html.push_str(&escape(paragraph));
        html.push_str("</p>");
    }
    html.push_str("</body></html>");
    html
}

/// The host of `url`, for the user to read.
fn host_of(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|url| url.host_str())
        .filter(|host| !host.is_empty())
        .unwrap_or_else(|| "this site".to_string())
}

/// What happened and what the user can do, for a failed load.
fn explain(cause: LoadFailure, host: &str) -> (String, &'static str) {
    use LoadFailure as F;
    const OWNER_MUST_FIX: &str =
        "Only the site's owner can fix this. Spiral did not open the page, because someone \
         could be reading or changing what you send.";
    match cause {
        F::NameNotFound => (
            format!("Spiral could not find {host}."),
            "Check the address for typing mistakes, and that you are connected to the internet.",
        ),
        F::Refused => (
            format!("{host} refused the connection."),
            "The site may be down for the moment. Try again in a few minutes.",
        ),
        F::TimedOut => (
            format!("{host} took too long to answer."),
            "The site may be busy, or your connection slow. Try again in a few minutes.",
        ),
        F::Unreachable => (
            format!("Spiral could not reach {host}."),
            "Check that you are connected to the internet.",
        ),
        F::Blocked => (
            format!("Spiral blocked the connection to {host}."),
            "Spiral's own safety rules do not allow this connection.",
        ),
        F::TooManyRedirects => (
            format!("{host} keeps sending Spiral from one address to another."),
            "Only the site's owner can fix this.",
        ),
        F::CertificateExpired { days } => (
            match days {
                Some(0) => format!("The certificate for {host} expired in the last day."),
                Some(1) => format!("The certificate for {host} expired yesterday."),
                Some(days) => format!("The certificate for {host} expired {days} days ago."),
                None => format!("The certificate for {host} has expired."),
            },
            "Check that the date and time on this computer are right. If they are, only the \
             site's owner can fix this. Spiral did not open the page, because it cannot be \
             sure which site it is.",
        ),
        F::CertificateNotYetValid => (
            format!("The certificate for {host} is not valid yet."),
            "The date or time on this computer may be wrong. Check them, then try again.",
        ),
        F::CertificateWrongHost => (
            format!("The certificate {host} sent belongs to a different site."),
            OWNER_MUST_FIX,
        ),
        F::CertificateUntrusted => (
            format!("The certificate for {host} was not issued by anyone Spiral trusts."),
            OWNER_MUST_FIX,
        ),
        F::CertificateInvalid => (
            format!("The certificate for {host} is not valid."),
            OWNER_MUST_FIX,
        ),
        F::SecureConnection => (
            format!("Spiral could not make a secure connection to {host}."),
            "The site may not support secure connections, or something on the network may be \
             in the way.",
        ),
        F::Interrupted => (
            format!("The connection to {host} broke before the page arrived."),
            "Try again. If it keeps happening, the site may be having trouble.",
        ),
    }
}

/// The page for a failed load of `url`.
pub(crate) fn failure_page(url: &str, error: &McpSessionError) -> String {
    let (heading, what, advice) = match error {
        McpSessionError::Load { cause, host, .. } => {
            // The renderer's word for which host failed (a redirect
            // may have led elsewhere), used only as text.
            let host = match host.as_str() {
                "" => host_of(url),
                host => shorten(host),
            };
            let (what, advice) = explain(*cause, &shorten(&host));
            ("This page did not open", what, advice)
        }
        McpSessionError::BadStatus(status, _) => {
            let host = shorten(&host_of(url));
            let (what, advice) = match status {
                404 | 410 => (
                    format!("{host} has no page at this address."),
                    "Check the address for typing mistakes.",
                ),
                401 | 403 => (
                    format!("{host} does not allow you to see this page."),
                    "You may need to sign in to the site first.",
                ),
                500..=599 => (
                    format!("{host} is having trouble."),
                    "Try again in a few minutes.",
                ),
                _ => (
                    format!("{host} answered without a page to show."),
                    "Try again in a few minutes.",
                ),
            };
            let what = format!("{what} (HTTP {status})");
            ("This page did not open", what, advice)
        }
        _ => (
            "This page did not open",
            format!("Spiral had a problem opening {}.", shorten(&host_of(url))),
            "Try again. If it keeps happening, the fault may be in Spiral.",
        ),
    };
    page(
        heading,
        &[
            what,
            advice.to_string(),
            format!("Press {RELOAD} to try again."),
        ],
    )
}

/// A file the user may save. The browser's own record: the address
/// is the one the user went to, never one a renderer named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DownloadOffer {
    pub url: String,
    /// Safe file name, the one shown and the one saved.
    pub filename: String,
    /// The page that offered the file (the current page
    /// when the file navigation failed): the download is
    /// re-fetched under this page's document context, so a
    /// file reached from a cross-site link does not ride
    /// in with first-party Strict cookies (M3-56 round 2).
    pub offered_from: String,
}

impl DownloadOffer {
    /// Offer the file at `url`, called `given` by the server (empty
    /// when it gave no name), reached from `offered_from`.
    pub(crate) fn new(url: &str, given: &str, offered_from: &str) -> Self {
        Self {
            url: url.to_string(),
            filename: if given.is_empty() {
                suggested_filename(url)
            } else {
                safe_filename(given)
            },
            offered_from: offered_from.to_string(),
        }
    }

    /// Ask whether to save it.
    pub(crate) fn page(&self) -> String {
        page(
            "This is a file to download",
            &[
                format!(
                    "{} sent a file: {}",
                    shorten(&host_of(&self.url)),
                    shorten(&self.filename)
                ),
                "Spiral cannot show it as a page. Nothing has been saved.".to_string(),
                format!("Press {SAVE} to save it to your downloads folder."),
            ],
        )
    }

    /// Say where it went.
    pub(crate) fn saved_page(&self, dest: &Path) -> String {
        let name = dest.file_name().map_or_else(
            || self.filename.clone(),
            |n| n.to_string_lossy().into_owned(),
        );
        page(
            "File saved",
            &[format!("{} is in your downloads folder.", shorten(&name))],
        )
    }

    /// Say why it could not be saved.
    pub(crate) fn failed_page(&self, error: &DownloadError) -> String {
        page(
            "The file was not saved",
            &[
                format!("Spiral could not save {}.", shorten(&self.filename)),
                format!("Reason: {error}"),
                format!("Press {SAVE} to try again."),
            ],
        )
    }

    /// Say the user stopped it, and that nothing was left behind.
    pub(crate) fn cancelled_page(&self) -> String {
        page(
            "Download cancelled",
            &[
                format!("{} was not saved.", shorten(&self.filename)),
                "Nothing was saved, and no partial file was left behind.".to_string(),
                format!("Press {SAVE} to try again."),
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(cause: LoadFailure, host: &str) -> String {
        failure_page(
            "https://shop.example/basket",
            &McpSessionError::Load {
                cause,
                host: host.to_string(),
                detail: "raw detail".to_string(),
            },
        )
    }

    #[test]
    fn a_failure_says_what_happened_what_to_do_and_how_to_retry() {
        for (cause, words) in [
            (LoadFailure::NameNotFound, "could not find shop.example"),
            (LoadFailure::Refused, "shop.example refused"),
            (LoadFailure::TimedOut, "took too long"),
            (
                LoadFailure::CertificateExpired { days: Some(1) },
                "certificate for shop.example expired yesterday",
            ),
            (
                LoadFailure::CertificateExpired { days: Some(40) },
                "expired 40 days ago",
            ),
            (LoadFailure::CertificateWrongHost, "a different site"),
        ] {
            let page = load(cause, "shop.example");
            assert!(page.contains(words), "{page}");
            assert!(page.contains("+R to try again"), "{page}");
            assert!(!page.contains("raw detail"), "{page}");
        }
    }

    #[test]
    fn a_hostile_name_stays_text_and_short() {
        let hostile = format!("<script>x</script>{}.evil.example", "a".repeat(500));
        let page = load(LoadFailure::Refused, &hostile);
        assert!(!page.contains("<script"), "{page}");
        assert!(page.contains("&lt;script"), "{page}");
        assert!(page.contains(".evil.example refused"), "{page}");
        assert!(page.len() < 1000, "{}", page.len());
        let offer = DownloadOffer::new("https://a.example/x", "../<b>.exe", "https://a.example/");
        assert_eq!(offer.filename, "_b_.exe");
        assert!(!offer.page().contains("<b>"));
    }

    #[test]
    fn an_offer_uses_the_address_when_the_server_gives_no_name() {
        let offer = DownloadOffer::new(
            "https://a.example/files/r.pdf?v=2",
            "",
            "https://a.example/",
        );
        assert_eq!(offer.filename, "r.pdf");
    }

    #[test]
    fn a_cancelled_offer_says_nothing_was_left_behind() {
        let offer = DownloadOffer::new(
            "https://a.example/files/report.pdf",
            "",
            "https://a.example/",
        );
        let page = offer.cancelled_page();
        assert!(page.contains("Download cancelled"), "{page}");
        assert!(page.contains("report.pdf was not saved"), "{page}");
        assert!(page.contains("no partial file was left behind"), "{page}");
        assert!(page.contains("+D to try again"), "{page}");
    }
}
