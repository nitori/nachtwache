//! Reading `robots.txt`: where the sitemaps are, and whether the site shuts
//! out all crawlers. The rules themselves are not obeyed; these are our own
//! sites.

/// What nachtwache takes from a `robots.txt`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Robots {
    /// The URLs of the `Sitemap:` lines, as written.
    pub sitemaps: Vec<String>,
    /// `Disallow: /` for all crawlers, with nothing allowed again.
    pub disallow_all: bool,
}

pub fn parse(text: &str) -> Robots {
    let mut robots = Robots::default();

    // A group is one or more `User-agent` lines followed by its rules.
    let mut agents_open = false;
    let mut for_all = false;
    let mut blocks_root = false;
    let mut allows_something = false;

    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        let Some((field, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();

        match field.trim().to_ascii_lowercase().as_str() {
            "sitemap" => {
                if !value.is_empty() {
                    robots.sitemaps.push(value.to_owned());
                }
            }
            "user-agent" => {
                if !agents_open {
                    // A new group starts.
                    for_all = false;
                    agents_open = true;
                }
                for_all |= value == "*";
            }
            "disallow" => {
                agents_open = false;
                blocks_root |= for_all && value == "/";
            }
            "allow" => {
                agents_open = false;
                allows_something |= for_all && !value.is_empty();
            }
            _ => agents_open = false,
        }
    }

    robots.disallow_all = blocks_root && !allows_something;
    robots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sitemap_lines_are_collected() {
        let robots = parse(
            "User-agent: *\nDisallow: /typo3/\n\n\
             Sitemap: https://www.example.org/sitemap.xml\n\
             sitemap:https://www.example.org/news.xml # the news\n\
             Sitemap:\n",
        );
        assert_eq!(
            robots.sitemaps,
            [
                "https://www.example.org/sitemap.xml",
                "https://www.example.org/news.xml"
            ]
        );
        assert!(!robots.disallow_all);
    }

    #[test]
    fn disallow_all_for_everyone() {
        assert!(parse("User-agent: *\nDisallow: /").disallow_all);
        assert!(parse("# staging\nUSER-AGENT: *\r\nDISALLOW: /  # all\r\n").disallow_all);
        // Several agents share one group.
        assert!(parse("User-agent: bingbot\nUser-agent: *\nDisallow: /").disallow_all);
    }

    #[test]
    fn everything_else_is_not_disallow_all() {
        for text in [
            "",
            "User-agent: *\nDisallow:",
            "User-agent: *\nDisallow: /intern/",
            "User-agent: GPTBot\nDisallow: /",
            "User-agent: GPTBot\nDisallow: /\n\nUser-agent: *\nDisallow: /typo3/",
            "User-agent: *\nDisallow: /\nAllow: /public/",
            "<html><body>Not found</body></html>",
        ] {
            assert!(!parse(text).disallow_all, "{text:?}");
        }
    }
}
