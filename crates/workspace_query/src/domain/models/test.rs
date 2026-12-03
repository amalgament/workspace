//! The spec's wire shape, which the web app and the OpenAPI schema share.

use serde_json::json;
use uuid::uuid;

use super::*;

#[test]
fn a_spec_reads_its_camel_case_wire_shape() {
    let spec: QuerySpec = serde_json::from_value(json!({
        "source": {"kind": "database_rows", "tableId": "7a000000-0000-0000-0000-00000000000a"},
        "filters": {"assignedToMe": false, "updatedWithinDays": 7,
            "properties": [{"propertyId": "9a000000-0000-0000-0000-0000000000a2",
                "values": [{"kind": "option", "value": "0a000000-0000-0000-0000-000000000002"}]}]},
        "query": {"kind": "sum", "propertyId": "9a000000-0000-0000-0000-0000000000a1"},
    }))
    .unwrap();

    assert_eq!(
        spec.source,
        RecordSource::DatabaseRows {
            table_id: uuid!("7a000000-0000-0000-0000-00000000000a")
        }
    );
    assert_eq!(
        spec.query,
        QueryKind::Sum {
            property_id: uuid!("9a000000-0000-0000-0000-0000000000a1")
        }
    );
    assert_eq!(spec.filters.updated_within_days, Some(7));
    assert_eq!(
        spec.filters.properties[0].values,
        vec![PropertyMatch::Option(uuid!(
            "0a000000-0000-0000-0000-000000000002"
        ))]
    );
}
