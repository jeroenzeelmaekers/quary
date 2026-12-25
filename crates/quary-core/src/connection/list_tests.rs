use super::*;

fn connection(name: &str, host: &str) -> ConnectionConfig {
    let mut config = ConnectionConfig::new(name, DriverKind::Postgres);
    config.host = host.into();
    config
}

struct Fixture {
    store: ConnectionStore,
    team: GroupId,
    empty: GroupId,
}

fn fixture() -> Fixture {
    let mut store = ConnectionStore::new();
    let team = store.create_group("Team");
    let empty = store.create_group("Archive");
    let mut add = |name: &str, host: &str, group: Option<&GroupId>, environment: Environment| {
        let mut config = connection(name, host);
        config.group_id = group.cloned();
        config.environment = environment;
        config.database = Some(format!("{}_db", name.to_lowercase()));
        store.create(config).unwrap();
    };
    add("Orders", "db.example.com", Some(&team), Environment::Production);
    add("Scratch", "localhost", None, Environment::Local);
    add("Billing", "billing.example.com", Some(&team), Environment::Staging);
    add("Sandbox", "localhost", None, Environment::Development);
    Fixture { store, team, empty }
}

fn names(sections: &[ListSection<'_>]) -> Vec<(Option<String>, Vec<String>)> {
    sections
        .iter()
        .map(|section| {
            (
                section.group.map(|g| g.name.clone()),
                section.connections.iter().map(|c| c.name.clone()).collect(),
            )
        })
        .collect()
}

fn owned(pairs: &[(Option<&str>, &[&str])]) -> Vec<(Option<String>, Vec<String>)> {
    pairs
        .iter()
        .map(|(group, list)| (group.map(str::to_owned), list.iter().map(|n| n.to_string()).collect()))
        .collect()
}

#[test]
fn ungrouped_come_first_then_groups_in_store_order_each_in_store_order() {
    let f = fixture();
    let listed = sections(&f.store, &ConnectionFilter::default());
    assert_eq!(
        names(&listed),
        owned(&[
            (None, &["Scratch", "Sandbox"]),
            (Some("Team"), &["Orders", "Billing"]),
            (Some("Archive"), &[]),
        ])
    );
    assert_eq!(listed[1].group_id(), Some(&f.team));
    assert_eq!(listed[2].group_id(), Some(&f.empty));
}

#[test]
fn moving_a_connection_changes_its_place_in_the_list() {
    let mut f = fixture();
    let id =
        |store: &ConnectionStore, name: &str| store.connections().iter().find(|c| c.name == name).unwrap().id.clone();
    let billing = id(&f.store, "Billing");
    f.store.move_connection(&billing, Some(&f.team), 0).unwrap();
    let scratch = id(&f.store, "Scratch");
    f.store.move_connection(&scratch, Some(&f.empty), 0).unwrap();
    assert_eq!(
        names(&sections(&f.store, &ConnectionFilter::default())),
        owned(&[
            (None, &["Sandbox"]),
            (Some("Team"), &["Billing", "Orders"]),
            (Some("Archive"), &["Scratch"]),
        ])
    );
}

#[test]
fn no_ungrouped_section_shows_when_every_connection_is_in_a_group() {
    let mut store = ConnectionStore::new();
    let team = store.create_group("Team");
    let mut config = connection("Orders", "localhost");
    config.group_id = Some(team);
    store.create(config).unwrap();
    assert_eq!(
        names(&sections(&store, &ConnectionFilter::default())),
        owned(&[(Some("Team"), &["Orders"])])
    );
    assert!(sections(&ConnectionStore::new(), &ConnectionFilter::default()).is_empty());
}

#[test]
fn a_search_keeps_only_matching_connections_and_hides_empty_sections() {
    let f = fixture();
    let search = |query: &str| names(&sections(&f.store, &ConnectionFilter::new(query)));
    assert_eq!(search("LOCALHOST"), owned(&[(None, &["Scratch", "Sandbox"])]));
    assert_eq!(search("bill"), owned(&[(Some("Team"), &["Billing"])]));
    assert_eq!(search("team"), owned(&[(Some("Team"), &["Orders", "Billing"])]));
    assert_eq!(search("production"), owned(&[(Some("Team"), &["Orders"])]));
    assert_eq!(search("postgresql dev"), owned(&[(None, &["Sandbox"])]));
    assert_eq!(search("scratch_db"), owned(&[(None, &["Scratch"])]));
    assert_eq!(search("  local   scratch "), owned(&[(None, &["Scratch"])]));
    assert_eq!(search("nothing matches"), owned(&[]));
}

#[test]
fn every_word_of_a_search_must_match_somewhere() {
    let config = connection("Orders", "db.example.com");
    let group = ConnectionGroup {
        id: GroupId::generate(),
        name: "Team".into(),
        unknown: Default::default(),
    };
    assert!(ConnectionFilter::new("").matches(&config, None));
    assert!(ConnectionFilter::new("orders example").matches(&config, None));
    assert!(!ConnectionFilter::new("orders staging").matches(&config, None));
    assert!(ConnectionFilter::new("orders team").matches(&config, Some(&group)));
    assert!(ConnectionFilter::new("   ").is_empty());
}

#[test]
fn collapsed_sections_are_out_of_keyboard_reach() {
    let f = fixture();
    let listed = sections(&f.store, &ConnectionFilter::default());
    let all = reachable(&listed, |_| false);
    assert_eq!(all.len(), 4);
    let team = f.team.clone();
    let open = reachable(&listed, |group| group == Some(&team));
    let ungrouped: Vec<_> = listed[0].connections.iter().map(|c| c.id.clone()).collect();
    assert_eq!(open, ungrouped);
}

fn ids(count: usize) -> Vec<ConnectionId> {
    (0..count).map(|_| ConnectionId::generate()).collect()
}

#[test]
fn arrows_step_through_the_list_and_stop_at_its_ends() {
    let list = ids(3);
    assert_eq!(step(&list, None, Step::Down), Some(list[0].clone()));
    assert_eq!(step(&list, None, Step::Up), Some(list[2].clone()));
    assert_eq!(step(&list, Some(&list[0]), Step::Down), Some(list[1].clone()));
    assert_eq!(step(&list, Some(&list[2]), Step::Down), Some(list[2].clone()));
    assert_eq!(step(&list, Some(&list[1]), Step::Up), Some(list[0].clone()));
    assert_eq!(step(&list, Some(&list[0]), Step::Up), Some(list[0].clone()));
    assert_eq!(step(&list, Some(&list[1]), Step::First), Some(list[0].clone()));
    assert_eq!(step(&list, Some(&list[1]), Step::Last), Some(list[2].clone()));
    let gone = ConnectionId::generate();
    assert_eq!(step(&list, Some(&gone), Step::Down), Some(list[0].clone()));
    assert_eq!(step(&[], Some(&list[0]), Step::Down), None);
}

#[test]
fn the_selection_survives_a_change_while_its_connection_is_listed() {
    let list = ids(3);
    assert_eq!(keep(&list, Some(&list[1])), Some(list[1].clone()));
    assert_eq!(keep(&list, Some(&ConnectionId::generate())), Some(list[0].clone()));
    assert_eq!(keep(&list, None), Some(list[0].clone()));
    assert_eq!(keep(&[], Some(&list[0])), None);
}

#[test]
fn removing_the_selection_selects_its_neighbour() {
    let list = ids(3);
    assert_eq!(after_removing(&list, &list[1]), Some(list[2].clone()));
    assert_eq!(after_removing(&list, &list[2]), Some(list[1].clone()));
    assert_eq!(after_removing(&list[..1], &list[0]), None);
    assert_eq!(after_removing(&list, &ConnectionId::generate()), None);
}

#[test]
fn environments_and_drivers_have_labels() {
    let labels: Vec<_> = Environment::ALL.iter().map(|e| e.label()).collect();
    assert_eq!(labels, ["Local", "Development", "Staging", "Production"]);
    assert_eq!(DriverKind::Postgres.label(), "PostgreSQL");
    assert_eq!(DriverKind::Sqlite.label(), "SQLite");
    assert_eq!(DriverKind::DuckDb.label(), "DuckDB");
}
