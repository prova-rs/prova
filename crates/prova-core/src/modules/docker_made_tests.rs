//! What prova makes in the daemon, it takes away: a container goes with its anonymous volumes, by
//! `:stop` and by the `Drop` backstop alike, a start that fails before it hands the container over
//! leaves none behind, and everything it makes carries [`MADE_LABEL`], the one mark a reaper matches.
//! Each needs a daemon, and skips without one, as the module's other daemon tests do.

use std::time::Duration;

use bollard::container::ListContainersOptions;

use super::*;

fn silent() -> crate::progress::NullProgressArc {
    crate::progress::null()
}

/// An image of its own for one test, whose one `VOLUME` makes every container of it own an anonymous
/// volume, as postgres's and redis's do. Its tag is the test's alone, so the containers of it are this
/// test's alone.
async fn volume_image(name: &str) -> String {
    let dir = std::env::temp_dir().join(format!("prova-made-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a context");
    std::fs::write(dir.join("Dockerfile"), "FROM alpine:3.20\nVOLUME /data\n").expect("a dockerfile");
    let tag = format!("prova-made-{name}-{}:probe", std::process::id());
    let spec = BuildSpec {
        context: dir.display().to_string(),
        dockerfile: "Dockerfile".into(),
        tag: tag.clone(),
        buildargs: Vec::new(),
        secrets: Vec::new(),
        target: None,
        pull: false,
        nocache: false,
        first_byte: Some(DEFAULT_BUILD_FIRST_BYTE),
    };
    let built = build(spec).await.expect("the probe image builds");
    let _ = std::fs::remove_dir_all(&dir);
    built
}

fn spec_of(image: &str, fault: usize) -> Spec {
    Spec {
        image: image.to_string(),
        ports: if fault > 0 { vec![(80, None)] } else { Vec::new() },
        env: Vec::new(),
        command: vec!["sleep".to_string(), "60".to_string()],
        wait: None,
        network: None,
        alias: None,
        extra_hosts: Vec::new(),
        files: Vec::new(),
        fault_empty_binding: fault,
    }
}

/// The anonymous volumes `id` mounts, by name.
async fn volumes_of(client: &Docker, id: &str) -> Vec<String> {
    let inspected = client.inspect_container(id, None).await.expect("inspected");
    inspected.mounts.unwrap_or_default().into_iter().filter_map(|m| m.name).collect()
}

/// How far apart a daemon is asked again, while a removal it was handed lands.
const ASKED_EVERY: Duration = Duration::from_millis(200);

/// Whether the daemon still holds `volume`, asked up to `asks` times, [`ASKED_EVERY`] apart (the `Drop`
/// backstop removes it in a child of its own, so its answer comes a moment later). Bounded by its count,
/// so it reads no clock.
async fn held_after(client: &Docker, volume: &str, asks: usize) -> bool {
    for ask in 0..=asks {
        if client.inspect_volume(volume).await.is_err() {
            return false;
        }
        if ask < asks {
            tokio::time::sleep(ASKED_EVERY).await;
        }
    }
    true
}

/// The containers of `image`, running or not.
async fn containers_of(client: &Docker, image: &str) -> Vec<String> {
    let filters = HashMap::from([("ancestor".to_string(), vec![image.to_string()])]);
    let listed = client
        .list_containers(Some(ListContainersOptions { all: true, filters, ..Default::default() }))
        .await
        .expect("listed");
    listed.into_iter().filter_map(|c| c.id).collect()
}

/// Every container of `image` gone, asked up to `asks` times, [`ASKED_EVERY`] apart: what is left at the last.
async fn none_left(client: &Docker, image: &str, asks: usize) -> Vec<String> {
    let mut left = containers_of(client, image).await;
    for _ in 0..asks {
        if left.is_empty() {
            break;
        }
        tokio::time::sleep(ASKED_EVERY).await;
        left = containers_of(client, image).await;
    }
    left
}

async fn remove_image(client: &Docker, image: &str) {
    let opts = bollard::image::RemoveImageOptions { force: true, ..Default::default() };
    let _ = client.remove_image(image, Some(opts), None).await;
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime")
}

/// A container `:stop` removes takes its anonymous volume with it, and so does one the `Drop` backstop
/// removes: 12,089 volumes, 212 GB, were left on one host by runs that removed each container alone.
/// Both carry prova's label, as the image it built does.
/// SEEN RED with removal by `force` alone: the volume is still held after each.
#[test]
fn a_removed_container_takes_its_volumes_and_says_it_is_provas() {
    if !crate::docker_runs_linux_containers() {
        crate::errln!("skipping: docker is not available");
        return;
    }
    runtime().block_on(async {
        let client = connect().await.expect("a daemon");
        let image = volume_image("volumes").await;
        let labels = client.inspect_image(&image).await.expect("inspected").config.and_then(|c| c.labels);
        assert_eq!(labels.unwrap_or_default().get(MADE_LABEL).map(String::as_str), Some("1"), "the image is prova's");

        let mut stopped = start(spec_of(&image, 0), &silent()).await.expect("started");
        let inspected = client.inspect_container(&stopped.id, None).await.expect("inspected");
        let labels = inspected.config.and_then(|c| c.labels).unwrap_or_default();
        assert_eq!(labels.get(MADE_LABEL).map(String::as_str), Some("1"), "the container is prova's");
        let volumes = volumes_of(&client, &stopped.id).await;
        assert_eq!(volumes.len(), 1, "one anonymous volume: {volumes:?}");
        stop(&mut stopped).await;
        assert!(!held_after(&client, &volumes[0], 0).await, "stopped: its volume went with it");

        let dropped = start(spec_of(&image, 0), &silent()).await.expect("started");
        let volumes = volumes_of(&client, &dropped.id).await;
        drop(dropped);
        assert!(!held_after(&client, &volumes[0], 100).await, "dropped: its volume went with it");

        remove_image(&client, &image).await;
    });
}

/// A start that gives up after creating its container leaves none behind: the last of its attempts
/// used to return with that one still in the daemon, holding its volume.
/// SEEN RED with the last attempt's container never removed: one left of the image.
#[test]
fn a_start_that_gives_up_leaves_no_container() {
    if !crate::docker_runs_linux_containers() {
        crate::errln!("skipping: docker is not available");
        return;
    }
    runtime().block_on(async {
        let client = connect().await.expect("a daemon");
        let image = volume_image("gives-up").await;
        let refused = start(spec_of(&image, 99), &silent()).await;
        assert!(refused.is_err(), "spoiled past its retries, it gives up");
        drop(refused);
        let left = none_left(&client, &image, 100).await;
        assert!(left.is_empty(), "no container of it left: {left:?}");
        remove_image(&client, &image).await;
    });
}

/// A network prova makes is prova's by its label, made either way: `docker.network` through the
/// daemon's API, and a topology's `ctx.network` through the CLI. Its stop takes it away.
/// SEEN RED with networks made unlabelled: a leaked one was nothing a reaper could match.
#[test]
fn a_network_prova_makes_says_it_is_provas() {
    assert_eq!(network_options("n").labels.get(MADE_LABEL).map(String::as_str), Some("1"), "docker.network");
    if !crate::docker_runs_linux_containers() {
        crate::errln!("skipping: docker is not available");
        return;
    }
    let lua = mlua::Lua::new();
    let managed = create_managed_network(&lua).expect("a network");
    let name = managed.borrow::<Network>().expect("a network").name.clone();
    runtime().block_on(async {
        let client = connect().await.expect("a daemon");
        let inspected = client
            .inspect_network(&name, None::<bollard::network::InspectNetworkOptions<String>>)
            .await
            .expect("inspected");
        let labels = inspected.labels.unwrap_or_default();
        assert_eq!(labels.get(MADE_LABEL).map(String::as_str), Some("1"), "ctx.network");
        let _ = client.remove_network(&name).await;
    });
    managed.borrow_mut::<Network>().expect("a network").removed = true;
}

/// An image the reaper decided goes is removed by id even when it carries two tags, as a cached build tagged again
/// under a second name does: by id alone, the daemon refuses it, and it would never go.
/// SEEN RED with the removal unforced: "must be forced - image is referenced in multiple repositories".
#[test]
fn an_image_tagged_twice_goes_by_its_id() {
    if !crate::docker_runs_linux_containers() {
        crate::errln!("skipping: docker is not available");
        return;
    }
    runtime().block_on(async {
        let client = connect().await.expect("a daemon");
        let image = volume_image("twice").await;
        let id = client.inspect_image(&image).await.expect("inspected").id.expect("an id");
        let second = format!("prova-made-twice-{}", std::process::id());
        let opts = bollard::image::TagImageOptions { repo: second.clone(), tag: "again".to_string() };
        client.tag_image(&image, Some(opts)).await.expect("tagged again");
        let removed = client.remove_image(&id, Some(super::reap::image_removal()), None).await;
        let gone = client.inspect_image(&id).await.is_err();
        remove_image(&client, &image).await;
        remove_image(&client, &format!("{second}:again")).await;
        assert!(removed.is_ok() && gone, "removed by id: {removed:?}");
    });
}
