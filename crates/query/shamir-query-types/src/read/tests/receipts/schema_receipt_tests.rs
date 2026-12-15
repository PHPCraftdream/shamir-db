use crate::admin::{ConstraintsDto, FieldRuleDto};
use crate::read::receipts::{
    DescribeTableReceipt, ListIndexesReceipt, SchemaGetReceipt, SchemaIndexEntry,
    SchemaMutationReceipt, SchemaReceiptDto,
};
use crate::read::{FieldId, IdPath, QueryRecord, TypedReplyDto};
use crate::wire::codec::{wire_decode, wire_encode};

fn path(id: u64) -> IdPath {
    IdPath::new(vec![FieldId::new(id).unwrap()]).unwrap()
}

fn rule() -> FieldRuleDto {
    FieldRuleDto {
        path: path(17),
        r#type: "string".into(),
        constraints: ConstraintsDto::default(),
        keyset_safe: false,
    }
}

#[test]
fn schema_receipts_preserve_payload_operation_and_presence() {
    let get = SchemaGetReceipt {
        table: "users".into(),
        repo: "main".into(),
        schema: vec![rule()],
        schema_version: 9,
    };
    let get_bytes = wire_encode(&get).unwrap();
    assert_eq!(wire_decode::<SchemaGetReceipt>(&get_bytes).unwrap(), get);

    let remove = SchemaMutationReceipt {
        table: Some(Some("users".into())),
        repo: Some(Some("main".into())),
        ok: Some(Some(true)),
        schema_version: 10,
        removed: Some(Some(false)),
    };
    let bytes = wire_encode(&remove).unwrap();
    let decoded: SchemaMutationReceipt = wire_decode(&bytes).unwrap();
    assert_eq!(decoded, remove);
    assert_eq!(decoded.removed, Some(Some(false)));

    let miss = SchemaMutationReceipt {
        table: Some(Some("users".into())),
        repo: Some(None),
        ok: Some(Some(false)),
        schema_version: 10,
        removed: Some(Some(false)),
    };
    let miss_bytes = wire_encode(&miss).unwrap();
    assert_eq!(
        wire_decode::<SchemaMutationReceipt>(&miss_bytes)
            .unwrap()
            .repo,
        Some(None)
    );
}

#[test]
fn schema_describe_indexes_and_receipt_record_are_typed_numeric_values() {
    let index = SchemaIndexEntry {
        name: "idx_email".into(),
        unique: true,
        kind: Some("btree".into()),
    };
    let describe = DescribeTableReceipt {
        table: "users".into(),
        repo: "main".into(),
        schema: vec![rule()],
        schema_version: 3,
        indexes: vec![index.clone()],
        validators: vec![],
        retention: Some(None),
        buffer: Some(None),
        owner: Some(None),
        group: Some(None),
        mode: Some(None),
    };
    let bytes = wire_encode(&describe).unwrap();
    let decoded: DescribeTableReceipt = wire_decode(&bytes).unwrap();
    assert_eq!(decoded, describe);
    assert_eq!(decoded.retention, Some(None));
    assert_eq!(decoded.buffer, Some(None));
    assert_eq!(decoded.owner, Some(None));
    assert_eq!(decoded.group, Some(None));
    assert_eq!(decoded.mode, Some(None));

    let absent = DescribeTableReceipt {
        retention: None,
        buffer: None,
        owner: None,
        group: None,
        mode: None,
        ..describe.clone()
    };
    let absent_bytes = wire_encode(&absent).unwrap();
    let absent_decoded: DescribeTableReceipt = wire_decode(&absent_bytes).unwrap();
    assert_eq!(absent_decoded, absent);
    assert_eq!(absent_decoded.retention, None);
    assert_eq!(absent_decoded.buffer, None);
    assert_eq!(absent_decoded.owner, None);
    assert_eq!(absent_decoded.group, None);
    assert_eq!(absent_decoded.mode, None);

    let list = ListIndexesReceipt {
        target: 3,
        indexes: vec![index],
    };
    assert_eq!(
        wire_decode::<ListIndexesReceipt>(&wire_encode(&list).unwrap()).unwrap(),
        list
    );

    let invalid = ListIndexesReceipt {
        target: 2,
        indexes: vec![],
    };
    assert!(wire_encode(&invalid).is_err());
    assert!(wire_decode::<ListIndexesReceipt>(&[0x82, 0x00, 0x02, 0x01, 0x90]).is_err());

    let receipt = SchemaReceiptDto::Get(SchemaGetReceipt {
        table: "users".into(),
        repo: "main".into(),
        schema: vec![rule()],
        schema_version: 9,
    });
    let record = QueryRecord::TypedReply(TypedReplyDto::SchemaReceipt(receipt));
    let bytes = wire_encode(&record).unwrap();
    assert_eq!(wire_decode::<QueryRecord>(&bytes).unwrap(), record);

    let list_record = QueryRecord::TypedReply(TypedReplyDto::ListIndexes(list));
    let bytes = wire_encode(&list_record).unwrap();
    assert_eq!(wire_decode::<QueryRecord>(&bytes).unwrap(), list_record);

    let describe_record = QueryRecord::TypedReply(TypedReplyDto::DescribeTable(describe));
    let bytes = wire_encode(&describe_record).unwrap();
    assert_eq!(wire_decode::<QueryRecord>(&bytes).unwrap(), describe_record);
}
