use super::*;

fn page(path: &str, title: &str) -> AppPage {
    AppPage {
        path: path.to_owned(),
        title: title.to_owned(),
        description: String::new(),
    }
}

#[test]
fn page_paths_are_plain_lowercase_words() {
    for good in ["/", "/contact", "/services/roofing", "/faq-2026"] {
        assert!(is_page_path(good), "{good}");
    }
    for bad in ["", "contact", "/Contact", "/contact/", "//x", "/a b", "/-x", "/x?y", "/../x"] {
        assert!(!is_page_path(bad), "{bad}");
    }
}

#[test]
fn a_site_needs_distinct_paths_and_titles() {
    assert!(check_pages(&[page("/", "Home"), page("/contact", "Contact us")]).is_ok());
    assert!(check_pages(&[page("/", "Home"), page("/", "Again")]).is_err());
    assert!(check_pages(&[page("/contact", "  ")]).is_err());
    assert!(check_pages(&[page("/contact/", "Contact")]).is_err());
}
