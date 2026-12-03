//! The pages of an app that is a website: their paths, titles and
//! descriptions, checked on save so a published site's addresses, titles
//! and sitemap are always well formed.

#[cfg(test)]
mod test;

use std::collections::HashSet;

use super::models::{
    AppError, AppPage, MAX_PAGE_DESCRIPTION_CHARS, MAX_PAGE_PATH_CHARS, MAX_PAGE_TITLE_CHARS,
    MAX_PAGES,
};

/// Whether `path` is a page path: `/`, or `/` then lowercase words of
/// letters, digits and `-`, joined by `/`, with no trailing `/`.
pub fn is_page_path(path: &str) -> bool {
    if path == "/" {
        return true;
    }
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    path.len() <= MAX_PAGE_PATH_CHARS
        && rest.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
}

fn invalid(message: String) -> AppError {
    AppError::Invalid(message)
}

/// Refuse pages a site can't serve: a bad or repeated path, a missing or
/// long title, a long description, or too many pages.
pub fn check_pages(pages: &[AppPage]) -> Result<(), AppError> {
    if pages.len() > MAX_PAGES {
        return Err(invalid(format!("a manifest declares at most {MAX_PAGES} pages")));
    }
    let mut paths = HashSet::new();
    for page in pages {
        let path = page.path.as_str();
        if !is_page_path(path) {
            return Err(invalid(format!(
                "page {path:?} needs a path such as / or /contact: lowercase letters, digits \
                 and - between slashes, at most {MAX_PAGE_PATH_CHARS} characters, no slash at \
                 the end"
            )));
        }
        if !paths.insert(path) {
            return Err(invalid(format!("the manifest declares page {path:?} twice")));
        }
        let title = page.title.trim();
        if title.is_empty() || title.chars().count() > MAX_PAGE_TITLE_CHARS {
            return Err(invalid(format!(
                "page {path:?} needs a title of 1 to {MAX_PAGE_TITLE_CHARS} characters"
            )));
        }
        if page.description.chars().count() > MAX_PAGE_DESCRIPTION_CHARS {
            return Err(invalid(format!(
                "page {path:?}: a description is at most {MAX_PAGE_DESCRIPTION_CHARS} characters"
            )));
        }
    }
    Ok(())
}
