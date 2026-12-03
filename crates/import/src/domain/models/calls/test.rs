use super::*;

/// Every import source is priced from the table, by its app's tier, and a
/// toolkit the table does not name is priced at the highest tier.
#[test]
fn every_source_is_priced_and_an_unlisted_app_costs_the_most() {
    assert_eq!(source_price_micros(ImportSource::Salesforce), 10_200);
    for source in [
        ImportSource::Hubspot,
        ImportSource::Jira,
        ImportSource::Trello,
        ImportSource::Slack,
    ] {
        assert_eq!(source_price_micros(source), 2_200, "{source:?}");
    }
    for source in [
        ImportSource::Asana,
        ImportSource::Attio,
        ImportSource::Clickup,
        ImportSource::Close,
        ImportSource::Github,
        ImportSource::Gohighlevel,
        ImportSource::Linear,
        ImportSource::Monday,
        ImportSource::Notion,
        ImportSource::Pipedrive,
        ImportSource::Todoist,
    ] {
        assert_eq!(source_price_micros(source), 700, "{source:?}");
    }
    assert_eq!(call_price_micros("quickbooks"), 10_200);
    assert_eq!(call_price_micros("some_new_app"), UNLISTED_PRICE_MICROS);
    assert_eq!(
        UNLISTED_PRICE_MICROS,
        CALL_PRICES_MICROS
            .iter()
            .map(|(_, price)| *price)
            .max()
            .unwrap()
    );
    // Every source is named in the table, so none falls to the unlisted price
    // by a slug mismatch; a new source must be priced deliberately.
    for source in ImportSource::all() {
        assert!(
            CALL_PRICES_MICROS
                .iter()
                .any(|(slug, _)| *slug == source.as_ref()),
            "{source:?} is not priced"
        );
    }
    // Each slug appears once.
    let mut slugs: Vec<_> = CALL_PRICES_MICROS.iter().map(|(slug, _)| *slug).collect();
    slugs.sort_unstable();
    slugs.dedup();
    assert_eq!(slugs.len(), CALL_PRICES_MICROS.len());
}

/// The limits are the owner's dollar amounts (2026-11-10), and a run on the
/// most expensive app still reads a large account.
#[test]
fn the_limits_are_the_cleared_dollar_ceilings() {
    assert_eq!(RUN_MICROS, 10_000_000);
    assert_eq!(ORG_MICROS_PER_DAY, 10_000_000);
    assert_eq!(FREE_IMPORT_MICROS, 5_000_000);
    assert_eq!(OUTSIDE_RUN_MICROS_PER_DAY, 500_000);
    assert_eq!(ALL_ORGS_MICROS_PER_DAY, 100_000_000);
    assert_eq!(
        RUN_MICROS / source_price_micros(ImportSource::Salesforce),
        980
    );
}

/// A mapped import names its app by toolkit slug, so every slug a source's
/// connection may use is priced as the source is, never at the unlisted
/// top tier.
#[test]
fn every_sources_app_slug_is_priced_as_the_source() {
    for source in ImportSource::all() {
        for slug in source.pipedream_app_slugs() {
            assert_eq!(
                call_price_micros(slug),
                source_price_micros(source),
                "{source:?} by {slug}"
            );
        }
    }
}
