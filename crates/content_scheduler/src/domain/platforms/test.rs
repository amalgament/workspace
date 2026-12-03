use serde_json::json;
use strum::IntoEnumIterator;

use super::*;

fn draft<'post>(text: &'post str) -> Draft<'post> {
    Draft {
        text,
        title: None,
        link: None,
        destination: "",
        media: 0,
    }
}

#[test]
fn every_platform_has_exactly_one_row_with_its_toolkit() {
    for platform in Platform::iter() {
        let rows: Vec<_> = PLATFORMS
            .iter()
            .filter(|spec| spec.platform == platform)
            .collect();
        assert_eq!(rows.len(), 1, "{platform}");
        assert_eq!(Platform::for_toolkit(rows[0].toolkit), Some(platform));
    }
}

#[test]
fn x_counts_the_link_toward_its_limit() {
    let text = "a".repeat(250);
    let fits = Draft {
        link: Some("https://example.com/x"),
        ..draft(&text)
    };
    let over = Draft {
        link: Some("https://example.com/a-much-longer-link"),
        ..draft(&text)
    };

    assert!(Platform::Twitter.spec().problems(fits).is_empty());
    assert_eq!(Platform::Twitter.spec().problems(over).len(), 1);
}

#[test]
fn each_platform_says_what_it_is_missing() {
    assert_eq!(
        Platform::Instagram.spec().problems(draft("Hi")),
        vec!["Instagram needs an image or a video.".to_owned()]
    );
    assert_eq!(
        Platform::Reddit.spec().problems(draft("Hi")),
        vec![
            "Reddit needs a title.".to_owned(),
            "Reddit needs the subreddit, without r/.".to_owned()
        ]
    );
    assert_eq!(
        Platform::Tiktok.spec().problems(Draft {
            media: 2,
            ..draft("Hi")
        }),
        vec!["TikTok needs exactly one video.".to_owned()]
    );
    assert_eq!(
        Platform::Linkedin
            .spec()
            .problems(Draft {
                destination: "urn:li:person:abc",
                media: 1,
                ..draft("Hi")
            })
            .len(),
        1
    );
}

fn outgoing<'post>(text: &'post str, media: &'post [MediaFile]) -> Outgoing<'post> {
    Outgoing {
        text,
        title: None,
        link: None,
        destination: "1234",
        media,
    }
}

#[test]
fn facebook_picks_the_action_for_its_media() {
    let image = MediaFile {
        url: "https://f/a.jpg".to_owned(),
        kind: MediaKind::Image,
    };
    let video = MediaFile {
        url: "https://f/a.mp4".to_owned(),
        kind: MediaKind::Video,
    };

    let text = steps(Platform::Facebook, &outgoing("Hi", &[])).unwrap();
    let photo = steps(
        Platform::Facebook,
        &outgoing("Hi", std::slice::from_ref(&image)),
    )
    .unwrap();
    let photos = steps(
        Platform::Facebook,
        &outgoing("Hi", &[image.clone(), image.clone()]),
    )
    .unwrap();
    let clip = steps(
        Platform::Facebook,
        &outgoing("Hi", std::slice::from_ref(&video)),
    )
    .unwrap();
    let mixed = steps(Platform::Facebook, &outgoing("Hi", &[image, video]));

    assert_eq!(text[0].action, "FACEBOOK_CREATE_POST");
    assert_eq!(
        text[0].arguments,
        json!({ "page_id": "1234", "message": "Hi" })
    );
    assert_eq!(photo[0].action, "FACEBOOK_CREATE_PHOTO_POST");
    assert_eq!(photos[0].action, "FACEBOOK_CREATE_MULTI_PHOTO_POST");
    assert_eq!(clip[0].action, "FACEBOOK_CREATE_VIDEO_POST");
    assert!(mixed.is_err());
}

#[test]
fn reddit_posts_a_bare_link_as_a_link_post() {
    let post = Outgoing {
        title: Some("Our guide"),
        link: Some("https://example.com/guide"),
        destination: "r/smallbusiness",
        ..outgoing("", &[])
    };

    let steps = steps(Platform::Reddit, &post).unwrap();

    assert_eq!(
        steps[0].arguments,
        json!({
            "subreddit": "smallbusiness",
            "title": "Our guide",
            "kind": "link",
            "url": "https://example.com/guide",
        })
    );
}

#[test]
fn created_ids_are_found_in_each_platforms_answer() {
    assert_eq!(created_id(&json!({ "id": "1_2" })), Some("1_2".to_owned()));
    assert_eq!(
        created_id(&json!({ "data": { "id": "99" } })),
        Some("99".to_owned())
    );
    assert_eq!(
        created_id(&json!({ "post_id": "p", "id": "photo" })),
        Some("p".to_owned())
    );
    assert_eq!(created_id(&json!({ "ok": true })), None);
}
