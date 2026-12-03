use super::*;

#[test]
fn our_group_wins_over_the_star_group_and_the_longest_rule_decides() {
    let robots = Robots::parse(
        "User-agent: *\nDisallow: /\n\n\
         User-agent: AmalgamentSiteCapture\nUser-agent: other\n\
         Disallow: /private # staff only\nAllow: /private/menu\nDisallow: /*.php$\nCrawl-delay: 30\n",
    );
    assert!(robots.allows("/about"));
    assert!(!robots.allows("/private/notes"));
    assert!(robots.allows("/private/menu/lunch"));
    assert!(!robots.allows("/form.php"));
    assert!(robots.allows("/form.php?x=1"));
    assert_eq!(
        robots.delay(),
        Some(MAX_CRAWL_DELAY),
        "a long delay is capped"
    );
}

#[test]
fn the_star_group_applies_when_ours_is_absent() {
    let robots = Robots::parse("User-agent: *\nDisallow: /admin\nDisallow:\n");
    assert!(!robots.allows("/admin/login"));
    assert!(robots.allows("/"));
    assert_eq!(
        Robots::parse("User-agent: googlebot\nDisallow: /\n"),
        Robots::AllowAll
    );
}

#[test]
fn an_unreadable_robots_allows_nothing_and_a_missing_one_everything() {
    assert!(!Robots::from_answer(Some(503), "").allows("/"));
    assert!(!Robots::from_answer(None, "").allows("/"));
    assert!(Robots::from_answer(Some(404), "").allows("/anything"));
}

fn link(href: &str, nav: bool) -> PageLink {
    PageLink {
        href: href.to_owned(),
        text: String::new(),
        nav,
    }
}

#[test]
fn next_pages_follow_the_navigation_on_the_same_host() {
    let start = Url::parse("https://www.example.com/").unwrap();
    let links = [
        link("https://www.example.com/blog", false),
        link("https://www.example.com/about/", true),
        link("https://www.example.com/about#team", true),
        link("https://www.example.com/", true),
        link("https://shop.example.com/", true),
        link("https://www.example.com/menu.pdf", true),
        link("https://www.example.com/admin", true),
        link("https://www.example.com/contact", true),
    ];
    let robots = Robots::parse("User-agent: *\nDisallow: /admin\n");
    let pages: Vec<String> = next_pages(&start, &links, &robots, 9)
        .into_iter()
        .map(|url| url.to_string())
        .collect();
    assert_eq!(
        pages,
        [
            "https://www.example.com/about",
            "https://www.example.com/contact",
            "https://www.example.com/blog",
        ]
    );
    assert_eq!(next_pages(&start, &links, &robots, 1).len(), 1);
}
