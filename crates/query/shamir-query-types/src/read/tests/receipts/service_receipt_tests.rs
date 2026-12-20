//! FK1 map-results freeze goldens (task #2377 stage 2).
//!
//! One golden block per frozen family: exact bytes through the reply envelope,
//! round trip, named-frame refusal, strict-member refusal and absent-versus-nil
//! preservation. The same accept/reject frames are pinned in
//! `wire/tests/wire_dictionary/vectors/numeric_vectors.json`.

use crate::admin::BufferConfigDto;
use crate::read::receipts::{
    AccessGroup, AccessPrincipal, AccessPrincipals, AccessTreeNode, AccessTreeReceipt,
    AlterRepoDurabilityReceipt, BindingDestination, BufferConfigOpKind, BufferConfigReceipt,
    DescribeFunctionReceipt, DescribeFunctionState, DescribeFunctionTier, DescribeRepoReceipt,
    FunctionDirectoryEntry, FunctionTierKind, FunctionTierMode, FunctionUpgradeState,
    FunctionValidatorReceiptDto, ListDirectoryReceipt, ListPublicationsReceipt,
    ListSubscriptionsReceipt, ListValidatorsReceipt, PublicationCatalogueRow, PublicationScope,
    ReplyTypeId, RepoDurability, RepoReceiptDto, RepoReplicationServe, RepoRetentionOverflow,
    RepoWalCommit, SeedIdentityRow, SeedReceiptRow, SubscriptionCatalogueRow, TypedReplyDto,
    UserDirectoryEntry, ValidatorBindingRow, ValidatorDirectoryEntry,
};
use crate::read::QueryRecord;
use crate::wire::codec::{wire_decode, wire_encode};

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("test hex literal"))
        .collect()
}

fn named_frame() -> Vec<u8> {
    vec![
        0x81, 0xa5, b't', b'a', b'b', b'l', b'e', 0xa5, b'u', b's', b'e', b'r', b's',
    ]
}

fn subscriptions_row() -> SubscriptionCatalogueRow {
    SubscriptionCatalogueRow {
        name: "s".into(),
        upstream: "u".into(),
        publication: "p".into(),
        profile: "f".into(),
        binding_version: 1,
        binding_generation: 1,
        binding_destinations: vec![BindingDestination {
            db: "d".into(),
            repo: "r".into(),
        }],
        state: "active".into(),
        seed_receipt: None,
        resync_from_receipt: None,
        quarantined: None,
        last_terminal_reason: None,
        status_message: None,
        seed_resume_validated: None,
    }
}

fn publications_receipt() -> ListPublicationsReceipt {
    ListPublicationsReceipt {
        publications: vec![PublicationCatalogueRow {
            name: "p".into(),
            scopes: vec![PublicationScope {
                db: "d".into(),
                repo: None,
                table: None,
            }],
        }],
    }
}

fn repo_receipt() -> RepoReceiptDto {
    RepoReceiptDto::DescribeRepo(DescribeRepoReceipt {
        describe_repo: "r".into(),
        repo: "d".into(),
        engine: "engine".into(),
        path: None,
        durability: RepoDurability {
            wal_commit: Some(Some(RepoWalCommit::Buffered)),
            wal_retention_max_bytes: Some(Some(4096)),
            on_wal_retention_exceeded: Some(Some(RepoRetentionOverflow::RefuseWrites)),
            replication_serve: Some(Some(RepoReplicationServe::Durable)),
        },
        durability_override: Some(None),
        lineage_id: None,
        history_epoch: None,
    })
}

fn access_tree() -> AccessTreeReceipt {
    AccessTreeReceipt {
        resources: AccessTreeNode {
            name: "root".into(),
            kind: "root".into(),
            owner: 0,
            owner_name: None,
            group: None,
            group_name: None,
            mode: 511,
            setuid: true,
            children: Some(Some(vec![])),
            builtin: None,
        },
        functions: vec![AccessTreeNode {
            name: "f".into(),
            kind: "function".into(),
            owner: 0,
            owner_name: None,
            group: None,
            group_name: None,
            mode: 511,
            setuid: false,
            children: None,
            builtin: Some(Some(true)),
        }],
        principals: AccessPrincipals {
            users: vec![AccessPrincipal {
                id: 1,
                name: "alice".into(),
            }],
            groups: vec![],
        },
    }
}

fn function_receipt() -> FunctionValidatorReceiptDto {
    FunctionValidatorReceiptDto::DescribeFunction(DescribeFunctionReceipt {
        name: "f".into(),
        lang: "wasm".into(),
        origin: None,
        abi: None,
        hash: None,
        size: None,
        optimize: FunctionTierMode::Auto,
        tier: Some(Some(DescribeFunctionTier {
            tier: FunctionTierKind::Optimized,
            mode: FunctionTierMode::Never,
            calls_observed: 3,
            upgrade_state: FunctionUpgradeState::Done,
        })),
        state: DescribeFunctionState::Unloadable {
            reason: "oops".into(),
        },
    })
}

fn buffer_config() -> BufferConfigReceipt {
    BufferConfigReceipt {
        config: Some(Some(BufferConfigDto {
            max_bytes: 1024,
            max_entries: 2,
            ttl_ms: None,
            flush_interval_ms: 3,
            flush_batch_size: 4,
        })),
        op_kind: BufferConfigOpKind::Set,
        table: "t".into(),
        repo: "r".into(),
    }
}

fn list_directory() -> ListDirectoryReceipt {
    ListDirectoryReceipt::Users(vec![UserDirectoryEntry {
        name: "alice".into(),
        principal64: 7,
        superuser: true,
        database: None,
    }])
}

fn accept_goldens() -> Vec<(&'static str, TypedReplyDto, &'static str)> {
    vec![
        (
            "list-subscriptions",
            TypedReplyDto::ListSubscriptions(ListSubscriptionsReceipt {
                subscriptions: vec![subscriptions_row()],
            }),
            "810b8100918800a17301a17502a17003a1660401050106918200a16401a17207a6616374697665",
        ),
        (
            "list-publications",
            TypedReplyDto::ListPublications(publications_receipt()),
            "810c8100918200a17001918100a164",
        ),
        (
            "repo-receipt",
            TypedReplyDto::RepoReceipt(repo_receipt()),
            "810f820000018500a17201a16402a6656e67696e650484000001cd10000200030005c0",
        ),
        (
            "access-tree",
            TypedReplyDto::AccessTree(access_tree()),
            "811083008600a4726f6f7401a4726f6f74020006cd01ff07c3089001918600a16601a866756e6374696f6e020006cd01ff07c209c30282009182000101a5616c6963650190",
        ),
        (
            "function-validator-receipt",
            TypedReplyDto::FunctionValidatorReceipt(function_receipt()),
            "8111820000018500a16601a47761736d0600078400010102020303030882000101a46f6f7073",
        ),
        (
            "buffer-config",
            TypedReplyDto::BufferConfig(buffer_config()),
            "811484008400cd0400010203030404010102a17403a172",
        ),
        (
            "list-directory",
            TypedReplyDto::ListDirectory(list_directory()),
            "811a82000401918300a5616c696365010702c3",
        ),
    ]
}

#[test]
fn service_receipt_goldens_round_trip_through_the_reply_envelope() {
    for (name, dto, expected_hex) in accept_goldens() {
        let expected = hex(expected_hex);
        let encoded = wire_encode(&dto).unwrap_or_else(|e| panic!("{name}: encode failed: {e}"));
        assert_eq!(encoded, expected, "{name}: exact bytes drifted");
        let decoded: TypedReplyDto =
            wire_decode(&encoded).unwrap_or_else(|e| panic!("{name}: decode failed: {e:?}"));
        assert_eq!(decoded, dto, "{name}: round trip drifted");
        let record = QueryRecord::TypedReply(Box::new(dto));
        let record_bytes = wire_encode(&record).unwrap();
        assert_eq!(wire_decode::<QueryRecord>(&record_bytes).unwrap(), record);
    }
}

#[test]
fn service_receipt_new_reply_ids_are_frozen() {
    let cases = [
        (11u8, ReplyTypeId::ListSubscriptions),
        (12, ReplyTypeId::ListPublications),
        (14, ReplyTypeId::TableIndexDdlReceipt),
        (15, ReplyTypeId::RepoReceipt),
        (16, ReplyTypeId::AccessTree),
        (17, ReplyTypeId::FunctionValidatorReceipt),
        (19, ReplyTypeId::RetentionReceipt),
        (20, ReplyTypeId::BufferConfig),
        (26, ReplyTypeId::ListDirectory),
    ];
    for (wire, expected) in cases {
        assert_eq!(wire_decode::<ReplyTypeId>(&[wire]).unwrap(), expected);
    }
    assert!(wire_decode::<TypedReplyDto>(&[0x81, 14, 0x80]).is_err());
    assert!(wire_decode::<TypedReplyDto>(&[0x81, 19, 0x80]).is_err());
}

#[test]
fn service_receipt_types_refuse_named_mode() {
    macro_rules! refuses_named {
        ($value:expr, $ty:ty) => {{
            assert!(rmp_serde::to_vec_named(&$value).is_err());
            assert!(rmp_serde::from_slice::<$ty>(&named_frame()).is_err());
        }};
    }

    for (_, dto, _) in accept_goldens() {
        refuses_named!(dto, TypedReplyDto);
    }
    refuses_named!(subscriptions_row(), SubscriptionCatalogueRow);
    refuses_named!(
        publications_receipt().publications[0].scopes[0].clone(),
        PublicationScope
    );
    refuses_named!(list_directory(), ListDirectoryReceipt);
    refuses_named!(list_directory_entry(), UserDirectoryEntry);
    refuses_named!(function_receipt(), FunctionValidatorReceiptDto);
    let tier = DescribeFunctionTier {
        tier: FunctionTierKind::Fast,
        mode: FunctionTierMode::Auto,
        calls_observed: 0,
        upgrade_state: FunctionUpgradeState::Idle,
    };
    refuses_named!(tier, DescribeFunctionTier);
    refuses_named!(buffer_config(), BufferConfigReceipt);
    refuses_named!(access_tree(), AccessTreeReceipt);
    refuses_named!(access_tree().resources, AccessTreeNode);
    refuses_named!(repo_receipt(), RepoReceiptDto);
    refuses_named!(repo_receipt_durability(), RepoDurability);
    let binding = ValidatorBindingRow {
        validator_id: "v".into(),
        priority: 1,
    };
    refuses_named!(binding, ValidatorBindingRow);
}

fn list_directory_entry() -> UserDirectoryEntry {
    UserDirectoryEntry {
        name: "alice".into(),
        principal64: 7,
        superuser: true,
        database: None,
    }
}

fn repo_receipt_durability() -> RepoDurability {
    RepoDurability {
        wal_commit: Some(Some(RepoWalCommit::Buffered)),
        wal_retention_max_bytes: Some(Some(1)),
        on_wal_retention_exceeded: Some(Some(RepoRetentionOverflow::RefuseWrites)),
        replication_serve: Some(Some(RepoReplicationServe::Durable)),
    }
}

#[test]
fn service_receipt_strict_member_refusals() {
    let refusals = [
        (
            "list-subscriptions-duplicate",
            "810b8200918800a17301a17502a17003a1660401050106918200a16401a17207a661637469766500918800a17301a17502a17003a1660401050106918200a16401a17207a6616374697665",
        ),
        (
            "list-subscriptions-unknown",
            "810b8200918800a17301a17502a17003a1660401050106918200a16401a17207a66163746976650900",
        ),
        (
            "list-subscriptions-wrong-role",
            "810b810005",
        ),
        (
            "list-publications-duplicate",
            "810c8200918200a17001918100a16400918200a17001918100a164",
        ),
        (
            "list-publications-unknown",
            "810c8200918200a17001918100a1640900",
        ),
        (
            "list-publications-wrong-role",
            "810c810005",
        ),
        (
            "repo-receipt-duplicate",
            "810f830000018500a17201a16402a6656e67696e650484000001cd10000200030005c00000",
        ),
        (
            "repo-receipt-unknown",
            "810f830000018500a17201a16402a6656e67696e650484000001cd10000200030005c00900",
        ),
        (
            "repo-receipt-wrong-role",
            "810f8200070180",
        ),
        (
            "access-tree-duplicate",
            "811084008600a4726f6f7401a4726f6f74020006cd01ff07c3089001918600a16601a866756e6374696f6e020006cd01ff07c209c30282009182000101a5616c6963650190008600a4726f6f7401a4726f6f74020006cd01ff07c30890",
        ),
        (
            "access-tree-unknown",
            "811084008600a4726f6f7401a4726f6f74020006cd01ff07c3089001918600a16601a866756e6374696f6e020006cd01ff07c209c30282009182000101a5616c69636501900900",
        ),
        (
            "access-tree-wrong-role",
            "81108300010190028200900190",
        ),
        (
            "function-validator-duplicate",
            "8111830000018500a16601a47761736d0600078400010102020303030882000101a46f6f70730000",
        ),
        (
            "function-validator-unknown",
            "8111830000018500a16601a47761736d0600078400010102020303030882000101a46f6f70730900",
        ),
        (
            "function-validator-wrong-role",
            "81118200090180",
        ),
        (
            "buffer-config-duplicate",
            "811485008400cd0400010203030404010102a17403a172008400cd0400010203030404",
        ),
        (
            "buffer-config-unknown",
            "811485008400cd0400010203030404010102a17403a1720900",
        ),
        (
            "buffer-config-wrong-role",
            "81148400a178010002a17403a172",
        ),
        (
            "list-directory-duplicate",
            "811a83000401918300a5616c696365010702c30004",
        ),
        (
            "list-directory-unknown",
            "811a83000401918300a5616c696365010702c30900",
        ),
        (
            "list-directory-wrong-role",
            "811a8200000190",
        ),
    ];
    for (name, frame) in refusals {
        assert!(
            wire_decode::<TypedReplyDto>(&hex(frame)).is_err(),
            "{name}: strict decode must refuse"
        );
    }
    for (name, _, accept) in accept_goldens() {
        let mut trailing = hex(accept);
        trailing.push(0x00);
        assert!(
            wire_decode::<TypedReplyDto>(&trailing).is_err(),
            "{name}: trailing bytes must be refused"
        );
    }
}

#[test]
fn service_receipt_absent_versus_explicit_nil_is_preserved() {
    let mut absent = repo_receipt();
    let RepoReceiptDto::DescribeRepo(ref mut body) = absent else {
        unreachable!()
    };
    body.path = None;
    let mut nil = absent.clone();
    let RepoReceiptDto::DescribeRepo(ref mut body_nil) = nil else {
        unreachable!()
    };
    body_nil.path = Some(None);
    let absent_bytes = wire_encode(&absent).unwrap();
    let nil_bytes = wire_encode(&nil).unwrap();
    assert_ne!(absent_bytes, nil_bytes);
    let decoded_absent: RepoReceiptDto = wire_decode(&absent_bytes).unwrap();
    let decoded_nil: RepoReceiptDto = wire_decode(&nil_bytes).unwrap();
    assert_eq!(decoded_absent, absent);
    assert_eq!(decoded_nil, nil);
    let RepoReceiptDto::DescribeRepo(ref decoded_body) = decoded_nil else {
        unreachable!()
    };
    assert_eq!(decoded_body.path, Some(None));
    let RepoReceiptDto::DescribeRepo(ref decoded_absent_body) = decoded_absent else {
        unreachable!()
    };
    assert_eq!(decoded_absent_body.path, None);

    let scope_none = PublicationScope {
        db: "d".into(),
        repo: None,
        table: None,
    };
    let scope_nil = PublicationScope {
        repo: Some(None),
        ..scope_none.clone()
    };
    let none_bytes = wire_encode(&scope_none).unwrap();
    let nil_bytes = wire_encode(&scope_nil).unwrap();
    assert_ne!(none_bytes, nil_bytes);
    assert_eq!(
        wire_decode::<PublicationScope>(&none_bytes).unwrap().repo,
        None
    );
    assert_eq!(
        wire_decode::<PublicationScope>(&nil_bytes).unwrap().repo,
        Some(None)
    );

    let directory_none = list_directory_entry();
    let directory_nil = UserDirectoryEntry {
        database: Some(None),
        ..directory_none.clone()
    };
    assert_ne!(
        wire_encode(&directory_none).unwrap(),
        wire_encode(&directory_nil).unwrap()
    );
    let decoded_nil: UserDirectoryEntry =
        wire_decode(&wire_encode(&directory_nil).unwrap()).unwrap();
    assert_eq!(decoded_nil.database, Some(None));

    let node_none = AccessTreeNode {
        name: "n".into(),
        kind: "table".into(),
        owner: 0,
        owner_name: None,
        group: None,
        group_name: None,
        mode: 0,
        setuid: false,
        children: None,
        builtin: None,
    };
    let node_nil = AccessTreeNode {
        builtin: Some(None),
        ..node_none.clone()
    };
    assert_ne!(
        wire_encode(&node_none).unwrap(),
        wire_encode(&node_nil).unwrap()
    );
    let decoded_node_nil: AccessTreeNode = wire_decode(&wire_encode(&node_nil).unwrap()).unwrap();
    assert_eq!(decoded_node_nil.builtin, Some(None));

    let row_none = subscriptions_row();
    let row_nil = SubscriptionCatalogueRow {
        status_message: Some(None),
        ..row_none.clone()
    };
    assert_ne!(
        wire_encode(&row_none).unwrap(),
        wire_encode(&row_nil).unwrap()
    );
    let decoded_row_nil: SubscriptionCatalogueRow =
        wire_decode(&wire_encode(&row_nil).unwrap()).unwrap();
    assert_eq!(decoded_row_nil.status_message, Some(None));

    let describe_none = DescribeFunctionReceipt {
        name: "f".into(),
        lang: "wasm".into(),
        origin: None,
        abi: None,
        hash: None,
        size: None,
        optimize: FunctionTierMode::Auto,
        tier: None,
        state: DescribeFunctionState::Loaded,
    };
    let describe_nil = DescribeFunctionReceipt {
        origin: Some(None),
        ..describe_none.clone()
    };
    assert_ne!(
        wire_encode(&describe_none).unwrap(),
        wire_encode(&describe_nil).unwrap()
    );
    let decoded_describe_nil: DescribeFunctionReceipt =
        wire_decode(&wire_encode(&describe_nil).unwrap()).unwrap();
    assert_eq!(decoded_describe_nil.origin, Some(None));

    let config_none = BufferConfigReceipt {
        config: None,
        op_kind: BufferConfigOpKind::Get,
        table: "t".into(),
        repo: "r".into(),
    };
    let config_nil = BufferConfigReceipt {
        config: Some(None),
        ..config_none.clone()
    };
    assert_ne!(
        wire_encode(&config_none).unwrap(),
        wire_encode(&config_nil).unwrap()
    );
    let decoded_config_nil: BufferConfigReceipt =
        wire_decode(&wire_encode(&config_nil).unwrap()).unwrap();
    assert_eq!(decoded_config_nil.config, Some(None));

    let durability_none = RepoDurability {
        wal_commit: None,
        wal_retention_max_bytes: None,
        on_wal_retention_exceeded: None,
        replication_serve: None,
    };
    let durability_nil = RepoDurability {
        wal_commit: Some(None),
        ..durability_none.clone()
    };
    assert_ne!(
        wire_encode(&durability_none).unwrap(),
        wire_encode(&durability_nil).unwrap()
    );
    let decoded_durability_nil: RepoDurability =
        wire_decode(&wire_encode(&durability_nil).unwrap()).unwrap();
    assert_eq!(decoded_durability_nil.wal_commit, Some(None));
}

#[test]
fn service_receipt_extra_variants_round_trip() {
    // Cover the remaining op-kinds / entry kinds beyond the goldens.
    let validators = FunctionValidatorReceiptDto::ListValidators(ListValidatorsReceipt {
        validators: vec![ValidatorBindingRow {
            validator_id: "v1".into(),
            priority: 1000,
        }],
        table: "t".into(),
    });
    assert_eq!(
        wire_decode::<FunctionValidatorReceiptDto>(&wire_encode(&validators).unwrap()).unwrap(),
        validators
    );

    let alter = RepoReceiptDto::AlterRepoDurability(AlterRepoDurabilityReceipt {
        altered_repo: "r".into(),
        altered: true,
        durability: repo_receipt_durability(),
    });
    assert_eq!(
        wire_decode::<RepoReceiptDto>(&wire_encode(&alter).unwrap()).unwrap(),
        alter
    );

    let directories = [
        ListDirectoryReceipt::Functions(vec![FunctionDirectoryEntry {
            name: "f".into(),
            kind: "wasm".into(),
        }]),
        ListDirectoryReceipt::Validators(vec![ValidatorDirectoryEntry {
            id: "v1".into(),
            name: "v".into(),
            kind: "wasm".into(),
            bound_in: vec!["t".into()],
        }]),
        ListDirectoryReceipt::FunctionFolders(vec!["folder".into()]),
    ];
    for directory in directories {
        let bytes = wire_encode(&directory).unwrap();
        assert_eq!(
            wire_decode::<ListDirectoryReceipt>(&bytes).unwrap(),
            directory
        );
    }

    let described = FunctionValidatorReceiptDto::DescribeFunction(DescribeFunctionReceipt {
        name: "f".into(),
        lang: "rust".into(),
        origin: Some(Some("mod".into())),
        abi: Some(Some(2)),
        hash: Some(None),
        size: Some(Some(64)),
        optimize: FunctionTierMode::Never,
        tier: None,
        state: DescribeFunctionState::Corrupt {
            expected: "aa".into(),
            actual: "bb".into(),
        },
    });
    assert_eq!(
        wire_decode::<FunctionValidatorReceiptDto>(&wire_encode(&described).unwrap()).unwrap(),
        described
    );

    let tree = AccessTreeReceipt {
        resources: access_tree().resources,
        functions: vec![],
        principals: AccessPrincipals {
            users: vec![],
            groups: vec![AccessGroup {
                id: 2,
                name: "g".into(),
                members: vec![AccessPrincipal {
                    id: 1,
                    name: "alice".into(),
                }],
            }],
        },
    };
    assert_eq!(
        wire_decode::<AccessTreeReceipt>(&wire_encode(&tree).unwrap()).unwrap(),
        tree
    );

    let seeded = SubscriptionCatalogueRow {
        seed_receipt: Some(Some(SeedReceiptRow {
            artifact_digest: "a".into(),
            source_db: "d".into(),
            source_repo: "r".into(),
            source_identity: SeedIdentityRow {
                lineage_id: [7u8; 16],
                history_epoch: 5,
            },
            schema_digest: "s".into(),
            source_version: 9,
            local_baseline: 1,
        })),
        ..subscriptions_row()
    };
    let seeded_reply = TypedReplyDto::ListSubscriptions(ListSubscriptionsReceipt {
        subscriptions: vec![seeded],
    });
    let bytes = wire_encode(&seeded_reply).unwrap();
    assert_eq!(wire_decode::<TypedReplyDto>(&bytes).unwrap(), seeded_reply);
}
