use super::*;

const KEY: &str = "sk_live_unit0test0key0never0real";

fn raw() -> RawAgent37Settings {
    RawAgent37Settings {
        api_key: Some(KEY.to_owned()),
        template: Some("amalgament-agent@3".to_owned()),
        egress_addresses: Some("203.0.113.7".to_owned()),
        deployment: Some("dev".to_owned()),
        ..RawAgent37Settings::default()
    }
}

fn error(raw: RawAgent37Settings) -> Agent37ConfigError {
    Agent37Settings::from_raw(raw).expect_err("these settings should be refused")
}

/// The network lock starts here: with no egress addresses configured there
/// are no settings, so there is no manager and no create.
#[test]
fn missing_egress_addresses_are_a_startup_error() {
    let missing = RawAgent37Settings {
        egress_addresses: None,
        ..raw()
    };
    assert_eq!(error(missing), Agent37ConfigError::EmptyEgressAddresses);
}

#[test]
fn an_address_list_with_nothing_in_it_is_a_startup_error() {
    for empty in ["", "   ", ",", " , ,\n"] {
        let settings = RawAgent37Settings {
            egress_addresses: Some(empty.to_owned()),
            ..raw()
        };
        assert_eq!(
            error(settings),
            Agent37ConfigError::EmptyEgressAddresses,
            "{empty:?} should not count as a list"
        );
        assert_eq!(
            EgressAddresses::parse(empty),
            Err(Agent37ConfigError::EmptyEgressAddresses)
        );
    }
}

/// A name on the list turns DNS on inside the sandbox, which a live check
/// found reaches outside name servers. No name, wildcard, named policy,
/// range, port, URL or IPv6 address is taken; the settings are refused.
#[test]
fn anything_but_a_literal_ipv4_address_is_refused() {
    for bad in [
        "egress.example.com",
        "*.egress.example.com",
        "allow-all",
        "deny-all",
        "*",
        "localhost",
        "203.0.113.0/24",
        "203.0.113.7/32",
        "203.0.113.7:443",
        "https://203.0.113.7",
        "2001:db8::1",
        "1.2.3",
        "203.0.113.256",
    ] {
        assert_eq!(
            EgressAddresses::parse(bad),
            Err(Agent37ConfigError::InvalidEgressAddress(bad.to_owned())),
            "{bad:?} should be refused"
        );
        // A name mixed in with good addresses is refused too.
        let mixed = RawAgent37Settings {
            egress_addresses: Some(format!("203.0.113.7,{bad}")),
            ..raw()
        };
        assert_eq!(
            error(mixed),
            Agent37ConfigError::InvalidEgressAddress(bad.to_owned()),
            "{bad:?} among good addresses should be refused"
        );
    }
}

/// agent37 never lets a sandbox reach these, so a list of them could only
/// ever produce a sandbox that cannot clone.
#[test]
fn an_address_a_sandbox_can_never_reach_is_refused() {
    for unreachable in [
        "10.0.0.5",
        "172.16.0.1",
        "192.168.1.1",
        "127.0.0.1",
        "169.254.169.254",
        "224.0.0.1",
        "255.255.255.255",
        "0.0.0.0",
    ] {
        assert_eq!(
            EgressAddresses::parse(unreachable),
            Err(Agent37ConfigError::UnreachableEgressAddress(
                unreachable.to_owned()
            )),
            "{unreachable:?} should be refused"
        );
    }
}

#[test]
fn an_address_list_is_sorted_and_deduplicated() {
    let list = EgressAddresses::parse("203.0.113.9, 198.51.100.4 203.0.113.9\n198.51.100.4")
        .expect("two addresses should parse");
    assert_eq!(
        list.addresses(),
        [
            Ipv4Addr::new(198, 51, 100, 4),
            Ipv4Addr::new(203, 0, 113, 9)
        ]
    );
    assert!(list.contains(Ipv4Addr::new(203, 0, 113, 9)));
    assert!(!list.contains(Ipv4Addr::new(203, 0, 113, 10)));
}

#[test]
fn more_than_a_hundred_entries_is_refused() {
    let many = (0..101)
        .map(|index| format!("203.0.113.{index}"))
        .collect::<Vec<_>>()
        .join(",");
    assert_eq!(
        EgressAddresses::parse(&many),
        Err(Agent37ConfigError::TooManyEgressAddresses(101))
    );
}

#[test]
fn the_key_the_template_and_the_deployment_are_required() {
    assert_eq!(
        error(RawAgent37Settings {
            api_key: None,
            ..raw()
        }),
        Agent37ConfigError::MissingApiKey
    );
    assert_eq!(
        error(RawAgent37Settings {
            api_key: Some("  ".to_owned()),
            ..raw()
        }),
        Agent37ConfigError::MissingApiKey
    );
    assert_eq!(
        error(RawAgent37Settings {
            template: None,
            ..raw()
        }),
        Agent37ConfigError::MissingTemplate
    );
    assert!(matches!(
        error(RawAgent37Settings {
            deployment: None,
            ..raw()
        }),
        Agent37ConfigError::InvalidDeployment(_)
    ));
}

/// The virtual machine type, with its own kernel, unless configuration says
/// otherwise.
#[test]
fn the_instance_type_defaults_to_vm() {
    let settings = Agent37Settings::from_raw(raw()).expect("the defaults should be valid");
    assert_eq!(settings.instance_type(), InstanceType::Vm);
    assert_eq!(
        settings.prices(),
        Agent37Prices::list_price(InstanceType::Vm)
    );
}

#[test]
fn the_instance_type_reads_agent37s_names() {
    for (name, expected) in [
        ("default", InstanceType::Shared),
        ("vm", InstanceType::Vm),
        ("performance", InstanceType::Performance),
    ] {
        let settings = Agent37Settings::from_raw(RawAgent37Settings {
            instance_type: Some(name.to_owned()),
            ..raw()
        })
        .expect("a known type should be accepted");
        assert_eq!(settings.instance_type(), expected);
        assert_eq!(expected.to_string(), name);
        assert_eq!(
            serde_json::to_value(expected).expect("the type should serialize"),
            serde_json::json!(name)
        );
    }
    assert_eq!(
        error(RawAgent37Settings {
            instance_type: Some("gpu".to_owned()),
            ..raw()
        }),
        Agent37ConfigError::InvalidInstanceType("gpu".to_owned())
    );
}

#[test]
fn the_urls_default_to_agent37s_hosts() {
    let settings = Agent37Settings::from_raw(raw()).expect("the defaults should be valid");
    assert_eq!(settings.api_url, "https://api.agent37.com/v1");
    assert_eq!(settings.sandbox_url, "https://sandbox.agent37.app");
    let id = InstanceId::parse("abcdefghij").expect("a plain id should parse");
    assert_eq!(
        instance_url(&settings.instance_url_template, &id, 8700),
        "https://abcdefghij-8700.agent37.app"
    );
}

/// The key goes to agent37 and nowhere else: a URL setting that names any
/// other host stops the service from starting.
#[test]
fn a_url_that_is_not_agent37_is_a_startup_error() {
    assert_eq!(
        error(RawAgent37Settings {
            api_url: Some("https://api.example.com/v1".to_owned()),
            ..raw()
        }),
        Agent37ConfigError::KeyHostNotAllowed {
            setting: "AGENT37_API_URL"
        }
    );
    assert_eq!(
        error(RawAgent37Settings {
            sandbox_url: Some("https://agent37.app.example.com".to_owned()),
            ..raw()
        }),
        Agent37ConfigError::KeyHostNotAllowed {
            setting: "AGENT37_SANDBOX_URL"
        }
    );
    assert_eq!(
        error(RawAgent37Settings {
            instance_url_template: Some("https://{id}-{port}.example.com".to_owned()),
            ..raw()
        }),
        Agent37ConfigError::KeyHostNotAllowed {
            setting: "AGENT37_INSTANCE_URL_TEMPLATE"
        }
    );
}

#[test]
fn a_url_that_would_send_the_key_in_the_clear_is_a_startup_error() {
    assert_eq!(
        error(RawAgent37Settings {
            api_url: Some("http://api.agent37.com/v1".to_owned()),
            ..raw()
        }),
        Agent37ConfigError::InsecureUrl {
            setting: "AGENT37_API_URL"
        }
    );
}

#[test]
fn an_instance_url_template_needs_both_placeholders() {
    assert_eq!(
        error(RawAgent37Settings {
            instance_url_template: Some("https://{id}.agent37.app".to_owned()),
            ..raw()
        }),
        Agent37ConfigError::InstanceUrlTemplatePlaceholders
    );
}

#[test]
fn prices_and_sweep_bounds_come_from_configuration() {
    let settings = Agent37Settings::from_raw(RawAgent37Settings {
        vcpu_minute_nanos: Some("50000".to_owned()),
        memory_gb_minute_nanos: Some("40000".to_owned()),
        disk_gb_minute_nanos: Some("3000".to_owned()),
        sweep_max_deletes: Some("5".to_owned()),
        sweep_min_age_secs: Some("120".to_owned()),
        ..raw()
    })
    .expect("numeric settings should parse");
    assert_eq!(
        settings.prices(),
        Agent37Prices {
            vcpu_minute_nanos: 50_000,
            memory_gb_minute_nanos: 40_000,
            disk_gb_minute_nanos: 3_000,
        }
    );
    assert_eq!(
        settings.sweep(),
        SweepLimits {
            max_deletes: 5,
            min_age: Duration::from_secs(120),
        }
    );
    assert_eq!(
        error(RawAgent37Settings {
            vcpu_minute_nanos: Some("cheap".to_owned()),
            ..raw()
        }),
        Agent37ConfigError::InvalidNumber {
            setting: "AGENT37_VCPU_MINUTE_NANOS"
        }
    );
}

/// The key never prints: not on its own, not inside the settings, and not in
/// any configuration error.
#[test]
fn the_key_is_redacted_in_debug_output() {
    let key = Agent37ApiKey::new(KEY).expect("a plain key should be accepted");
    assert_eq!(format!("{key:?}"), "Agent37ApiKey([redacted])");

    let settings = Agent37Settings::from_raw(raw()).expect("the defaults should be valid");
    let shown = format!("{settings:?}");
    assert!(!shown.contains(KEY), "settings Debug leaked the key");
    assert!(shown.contains(REDACTED));

    let refused = Agent37ApiKey::new("bad key\twith spaces").expect_err("not header-safe");
    assert!(!format!("{refused:?} {refused}").contains("bad key"));
}

#[test]
fn the_key_is_redacted_out_of_text() {
    let key = Agent37ApiKey::new(KEY).expect("a plain key should be accepted");
    let echoed = format!("unauthorized: Bearer {KEY} is not valid");
    assert!(key.appears_in(&echoed));
    assert_eq!(
        key.redact(&echoed),
        "unauthorized: Bearer [redacted] is not valid"
    );
}

/// The id becomes part of the host name the key is sent to, so only a plain
/// id is one.
#[test]
fn an_instance_id_is_lowercase_letters_and_digits() {
    assert!(InstanceId::parse("abcde12345").is_some());
    for bad in [
        "",
        "ABCDE12345",
        "evil.example.com",
        "abc/def",
        "abc-8700.evil.example.com/x",
        "abc def",
        "a".repeat(33).as_str(),
    ] {
        assert!(
            InstanceId::parse(bad).is_none(),
            "{bad:?} should be refused"
        );
    }
}

#[test]
fn a_deployment_tag_is_a_short_plain_word() {
    assert!(DeploymentTag::new("prod-us_1.a").is_ok());
    for bad in ["", "Prod", "a b", "a/b", "x".repeat(65).as_str()] {
        assert!(
            DeploymentTag::new(bad).is_err(),
            "{bad:?} should be refused"
        );
    }
}

/// The warm pool is off unless configured, and a depth over the cap is a
/// startup error rather than a fleet.
#[test]
fn pool_depths_default_to_off_and_are_capped() {
    let settings = Agent37Settings::from_raw(raw()).expect("valid settings");
    assert!(settings.pool.is_off());

    let settings = Agent37Settings::from_raw(RawAgent37Settings {
        pool_running: Some("1".to_owned()),
        pool_stopped: Some("2".to_owned()),
        ..raw()
    })
    .expect("valid settings");
    assert_eq!(
        settings.pool,
        PoolDepth {
            running: 1,
            stopped: 2
        }
    );

    for (running, stopped) in [("11", "0"), ("0", "11"), ("-1", "0"), ("one", "0")] {
        assert!(matches!(
            error(RawAgent37Settings {
                pool_running: Some(running.to_owned()),
                pool_stopped: Some(stopped.to_owned()),
                ..raw()
            }),
            Agent37ConfigError::InvalidNumber { .. }
        ));
    }
}
