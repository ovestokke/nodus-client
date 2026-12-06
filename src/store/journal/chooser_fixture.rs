use super::*;
use crate::{
    store::fixture_tests::{fixture_rpc, fresh_root, test_client},
    ui::conflicts::{self, Chooser},
};
use gpui::{App, Application, Bounds, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_component::Root;
use resolution::{Decision, Resolver};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

#[test]
#[ignore = "interactive Wayland acceptance; requires a new authorized fixture via tests/canonical-journal.sh --chooser"]
fn canonical_native_chooser() -> Result<()> {
    let fixture = fresh_root("NODUS_F_FIXTURE_DIR");
    let root = fresh_root("NODUS_F_LOCAL_DIR");
    let socket = fixture.join("control.sock");
    let manifest: Value = decode(&fs::read_to_string(fixture.join("runtime.json"))?)?;
    let fixture_id = std::env::var("NODUS_JOURNAL_FIXTURE_ID").map_err(|_| invalid())?;
    checked(
        api::id(&fixture_id)
            && manifest["fixtureId"] == fixture_id
            && manifest["schema"] == "nodus.android-fixture/v1"
            && manifest["caFile"] == "ca.pem"
            && manifest["control"] == "control.sock"
            && private_file_metadata(&fs::metadata(&fixture)?)
            && private_file_metadata(&fs::metadata(&root)?)
            && std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some(),
    )?;
    let origin = manifest["origin"].as_str().ok_or_else(invalid)?;
    let url = url::Url::parse(origin).map_err(|_| invalid())?;
    checked(
        url.host_str() == Some("127.0.0.1")
            && url.port().is_some()
            && api::origin(origin)? == origin,
    )?;
    let seed = fixture_rpc(
        &socket,
        json!({"id":"chooser_seed","command":"seed","scenario":"inline-assets"}),
    );
    let note = seed["noteId"]
        .as_str()
        .filter(|id| api::id(id))
        .ok_or_else(invalid)?;
    let blob = seed["assets"][0]["blobId"]
        .as_str()
        .filter(|id| api::id(id))
        .ok_or_else(invalid)?;
    let base: api::Revision =
        serde_json::from_value(seed["revision"].clone()).map_err(|_| invalid())?;
    let attach = |id| {
        fixture_rpc(
            &socket,
            json!({"id":id, "command":"attach_ref", "noteId":note,
        "blobId":blob,"kind":"image","fileName":"concurrent-image.png","description":"Independent CLI change"}),
        )
    };
    let title = "Desktop field notes";
    let body = "\u{feff}Morning sketch\r\n\r\nÅlesund harbor\rWaterline\t  ";
    let staged = [
        ("Isolated profile A", "chooser_pair_a", title, body),
        (
            "Isolated profile B",
            "chooser_pair_b",
            "Unsent field notes",
            "Retain this conflict proposal.\r\n",
        ),
    ];
    let mut mirrors = Vec::new();
    for (index, (label, pair_id, title, text)) in staged.into_iter().enumerate() {
        let path = root.join(format!("chooser-{index}"));
        checked(!path.exists())?;
        let mut pairing = fixture_rpc(
            &socket,
            json!({"id":pair_id,"command":"issue_pairing","label":label}),
        );
        let Value::String(code) = pairing["code"].take() else {
            return Err(invalid());
        };
        let mirror = Arc::new(Mirror::open(&path, test_client(&fixture))?);
        let mut pairing = Some((origin.into(), Zeroizing::new(code)));
        checked(matches!(
            after_fixture_hold(|| mirror.refresh(pairing.take(), &AtomicBool::new(false)))?,
            SyncResult::Complete
        ))?;
        let journal = Journal::open(&mirror)?;
        journal.edit(
            note,
            EditBase::Snapshot(base.0),
            Source {
                title: title.into(),
                text: text.into(),
            },
        )?;
        mirrors.push((label.to_owned(), mirror));
    }
    attach("chooser_first_remote");
    let mut profiles = Vec::new();
    for (label, mirror) in &mirrors {
        let secret = Keyring::read(&mirror.profile()?.reference)?.ok_or_else(invalid)?;
        let journal = Journal::open(mirror)?;
        checked(after_fixture_hold(|| journal.step(note, &secret))? == Step::Review)?;
        // Newer draft stays local regardless of the choice for the frozen PATCH.
        journal.edit(
            note,
            EditBase::Draft(1),
            Source {
                title: "Newer local typing".into(),
                text: "Keep this in the journal.\n".into(),
            },
        )?;
        profiles.push((
            label.clone(),
            Arc::new(Resolver::new(mirror.clone(), note.into())?),
        ));
    }
    let driven = std::env::var_os("NODUS_CHOOSER_DRIVE_ACTIONS").is_some();
    if !driven {
        attach("chooser_second_remote"); // invalidates the retained reviewed revision
    }
    let driver_socket = socket.clone();
    let driver_note = note.to_owned();
    let driver_blob = blob.to_owned();
    // Once A gets past the intervening edit, hide its first real successful apply reply.
    mirrors[0]
        .1
        .client
        .lock()
        .map_err(|_| invalid())?
        .hide_next_patch_success();
    let window_profiles = profiles.clone();
    eprintln!(
        "Synthetic conflict profiles ready. Select a profile in the native window. Close after both decisions are confirmed."
    );
    Application::new().run(move |cx: &mut App| {
        gpui_component::init(cx);
        conflicts::bind(cx);
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1100.), px(800.)), cx);
        cx.open_window(
            WindowOptions {
                app_id: Some("nodus-conflict-acceptance".into()),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |window, cx| {
                window.set_window_title("Nodus Desktop · Isolated conflict acceptance");
                let chooser = cx.new(|cx| Chooser::new(window_profiles, true, window, cx));
                if driven {
                    drive(
                        &chooser,
                        window,
                        cx,
                        driver_socket,
                        driver_note,
                        driver_blob,
                    );
                }
                cx.new(|cx| Root::new(chooser, window, cx))
            },
        )
        .expect("open native conflict chooser");
        cx.activate(true);
    });
    let Some(Decision::Applied(applied)) = profiles[0].1.review()?.decision else {
        bail!("Profile A did not confirm Use submitted version.")
    };
    checked(profiles[1].1.review()?.decision == Some(Decision::Discarded))?;
    for (_, mirror) in &mirrors {
        let draft = draft(&*mirror.db()?, note)?.ok_or_else(invalid)?;
        checked(
            draft.generation == 2
                && draft.confirmed_generation.is_none()
                && draft.value.title == "Newer local typing",
        )?;
    }
    let verified = fixture_rpc(
        &socket,
        json!({"id":"chooser_verify","command":"verify_note","noteId":note}),
    );
    let final_note = &verified["note"];
    checked(
        final_note["revision"] == applied.to_string()
            && final_note["title"] == title
            && final_note["text"] == body,
    )?;
    for (i, (_, mirror)) in mirrors.iter().enumerate() {
        let device = mirror.profile()?.device;
        let obs = fixture_rpc(
            &socket,
            json!({"id":format!("chooser_obs_{i}"),"command":"observations","deviceId":device,"method":"POST"}),
        );
        let requests: Vec<_> = obs["requests"]
            .as_array()
            .ok_or_else(invalid)?
            .iter()
            .filter(|r| {
                r["path"]
                    .as_str()
                    .is_some_and(|p| p.starts_with("/api/v2/conflicts/"))
            })
            .collect();
        check_attempts(&requests, i == 0)?;
    }
    eprintln!(
        "Native choices confirmed: stale apply preserved, reviewed apply replayed exactly, discard confirmed without changing the CLI-observed note, both newer drafts retained."
    );
    Ok(())
}

fn check_attempts(requests: &[&Value], apply: bool) -> Result<()> {
    let completed: Vec<_> = requests
        .iter()
        .copied()
        .filter(|r| r["status"] != 429)
        .collect();
    let same_request = |a: &Value, b: &Value| {
        ["method", "path", "deviceId", "requestId", "bodySha256"]
            .into_iter()
            .all(|key| a[key] == b[key])
    };
    checked(completed.iter().all(|r| {
        r["requestId"].as_str().is_some_and(api::id)
            && r["bodySha256"]
                .as_str()
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            && r["responseDropped"] == false
            && r["path"]
                .as_str()
                .is_some_and(|p| p.ends_with(if apply { "/apply" } else { "/discard" }))
    }))?;
    if apply {
        let [stale, first, replay] = completed[..] else {
            return Err(invalid());
        };
        checked(
            stale["status"] == 409
                && first["status"] == 200
                && replay["status"] == 200
                && stale["path"] == first["path"]
                && stale["requestId"] != first["requestId"]
                && same_request(first, replay),
        )?;
    } else {
        checked(completed.len() == 1 && completed[0]["status"] == 200)?;
    }
    // A limiter may reject before consuming JSON (and therefore before the
    // device filter matches). Any tagged 429 must still identify a known choice.
    checked(
        requests
            .iter()
            .filter(|r| r["status"] == 429)
            .all(|r| completed.iter().any(|original| same_request(r, original))),
    )
}

// Bounded harness-only waits: a protected redemption or frozen PATCH is reused,
// and the journal never sends another PATCH after a durable conflict receipt.
fn after_fixture_hold<T>(mut step: impl FnMut() -> Result<T>) -> Result<T> {
    for attempt in 0..=1 {
        match step() {
            Err(error) if attempt == 0 => {
                let Some(hold) = error.downcast_ref::<api::RetryHold>() else {
                    return Err(error);
                };
                let wait = hold.remaining();
                ensure!(
                    wait <= Duration::from_secs(90),
                    "Fixture setup hold exceeds its retry budget."
                );
                eprintln!(
                    "Fixture setup waiting for server backpressure before exact continuation."
                );
                while !hold.remaining().is_zero() {
                    std::thread::sleep(hold.remaining());
                }
            }
            other => return other,
        }
    }
    unreachable!()
}

// A deterministic fallback for headless compositor seats without keyboard focus.
// Actions are routed through the native window's rendered dispatch tree, not
// called on the domain layer or simulated as successful results.
fn drive(
    chooser: &gpui::Entity<Chooser>,
    window: &mut gpui::Window,
    cx: &mut App,
    socket: PathBuf,
    note: String,
    blob: String,
) {
    use conflicts::*;
    let view = chooser.clone();
    let capture = |name: &str| {
        if let Some(root) = std::env::var_os("NODUS_CHOOSER_CAPTURE_DIR") {
            let display = std::env::var("WAYLAND_DISPLAY").expect("isolated Wayland display");
            assert!(Path::new(&display).is_absolute());
            let output = PathBuf::from(root).join(format!("{name}.png"));
            assert!(
                std::process::Command::new("grim")
                    .arg(output)
                    .status()
                    .is_ok_and(|s| s.success())
            );
        }
    };
    let plan: Vec<(&str, Option<Box<dyn gpui::Action>>)> = vec![
        ("01-select", Some(Box::new(NextConflict))),
        ("02-profile-a-review", Some(Box::new(NextConflict))),
        ("03-profile-b-review", Some(Box::new(ChooseCurrent))),
        ("04-confirm-current", Some(Box::new(ConfirmCurrent))),
        ("05-confirmed-discard", Some(Box::new(NextConflict))),
        ("06-profile-a-before-remote", None),
        ("07-snapshot-now-stale", Some(Box::new(ChooseSubmitted))),
        ("08-intervening-edit", Some(Box::new(ReviewUpdate))),
        ("09-reviewed-again", Some(Box::new(ChooseSubmitted))),
        ("10-unknown", Some(Box::new(RetryChoice))),
        ("11-confirmed-apply", None),
    ];
    window.spawn(cx, async move |cx| {
        let delay = cx.background_executor().clone();
        for (index, (label, action)) in plan.into_iter().enumerate() {
            // Require the actual view to reach exactly the expected state before
            // sending a positive action; no blind key sequence and no fallback click.
            let mut ready = false;
            let mut hold_count = 0;
            for _ in 0..280 {
                delay.timer(Duration::from_millis(250)).await;
                let state = cx.update(|_, cx| {
                    let chooser = view.read(cx);
                    let (selected, busy, confirm, outcome) = chooser.acceptance_state();
                    if let Some(error) = chooser.acceptance_error() { return Err(error.to_owned()); }
                    let hold = chooser.acceptance_hold();
                    if busy { return Ok((false, None)); }
                    Ok((match index {
                        0 => selected.is_none(),
                        1 | 5 | 6 => selected == Some(0) && chooser.has_review() && !confirm && outcome.is_none(),
                        2 => selected == Some(1) && chooser.has_review() && !confirm && outcome.is_none(),
                        3 => selected == Some(1) && confirm && outcome.is_none(),
                        4 => selected == Some(1) && outcome == Some(Decision::Discarded),
                        7 => selected == Some(0) && matches!(outcome, Some(Decision::Changed { reviewed_again: false, .. })),
                        8 => selected == Some(0) && matches!(outcome, Some(Decision::Changed { reviewed_again: true, .. })),
                        9 => selected == Some(0) && outcome == Some(Decision::Pending),
                        10 => selected == Some(0) && matches!(outcome, Some(Decision::Applied(_))),
                        _ => false,
                    }, hold))
                }).expect("candidate GPUI window closed early");
                match state {
                    // Pending with a typed hold is not the distinct unknown
                    // reply state. Resume the held action before testing readiness.
                    Ok((_, Some(hold))) => {
                        let wait = hold.remaining();
                        hold_count += 1;
                        assert!(hold_count <= 2 && wait <= Duration::from_secs(90), "native state {label} exceeded its Retry-After budget");
                        capture(&format!("waiting-{index}-{hold_count}"));
                        eprintln!("Native view waiting before {label} for server Retry-After.");
                        loop {
                            let left = hold.remaining();
                            if left.is_zero() { break; }
                            delay.timer(left).await;
                        }
                        let retry: &dyn gpui::Action = if index == 8 { &ReviewUpdate } else { &RetryChoice };
                        cx.update(|window, cx| {
                            let view = view.read(cx);
                            let (_, busy, _, decision) = view.acceptance_state();
                            assert!(!busy && view.acceptance_hold().is_some_and(|hold| hold.remaining().is_zero()));
                            assert!(if index == 8 { matches!(decision, Some(Decision::Changed { reviewed_again: false, .. })) }
                                else { decision == Some(Decision::Pending) });
                            view.acceptance_focus().dispatch_action(retry, window, cx);
                        }).expect("continue the held action in the candidate window");
                    }
                    Ok((value, None)) => ready = value,
                    Err(error) => {
                        eprintln!("Native view failed before {label}: {error}");
                        delay.timer(Duration::from_millis(350)).await;
                        capture("failed-view");
                        panic!("candidate reported an error before native view state {label}");
                    }
                }
                if ready { break; }
            }
            if !ready {
                capture("timed-out-view");
                panic!("candidate did not reach native view state {label}");
            }
            delay.timer(Duration::from_millis(350)).await;
            capture(label);
            eprintln!("Native view checked: {label}");
            if index == 5 {
                let (socket, note, blob) = (socket.clone(), note.clone(), blob.clone());
                delay.spawn(async move {
                    fixture_rpc(&socket, json!({"id":"chooser_second_remote", "command":"attach_ref", "noteId":note,
                        "blobId":blob,"kind":"image","fileName":"latest-concurrent.png","description":"Independent CLI change after review"}));
                }).await;
            }
            if let Some(action) = action {
                cx.update(|window, cx| {
                    let focus = view.read(cx).acceptance_focus();
                    focus.dispatch_action(action.as_ref(), window, cx);
                }).expect("dispatch action in candidate window");
            }
        }
        cx.update(|window, _| window.remove_window()).expect("close candidate window");
    }).detach();
}
