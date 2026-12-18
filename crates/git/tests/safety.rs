//! What a request or a session can't make git do: the fixes of the port, each with the test
//! that would have caught it.

mod common;

use std::os::unix::fs::symlink;
use std::path::Path;
use std::time::{Duration, Instant};

use common::{bundle, commit, git, store, tip, tmp};
use jardin_git::{GitStore, PrState};

/// A repository `demo` and a session clone with one commit on `session/s1/work`, bundled.
fn handed_back(gs: &GitStore, tmp: &Path) -> std::path::PathBuf {
    gs.create("demo", "", "main").unwrap();
    let work = tmp.join("work");
    gs.clone_into("demo", &work, "main", "session/s1/work", "s1", "s1@local")
        .unwrap();
    commit(&work, "hello.txt", "hello\n", "add hello");
    let b = tmp.join("s1.bundle");
    bundle(&work, &b, &["session/s1/work"]);
    b
}

#[test]
fn revisions_are_never_options() {
    let (_keep, tmp) = tmp();
    let gs = store(&tmp.join("data"));
    gs.create("demo", "", "main").unwrap();
    let target = tmp.join("written");
    let rev = format!("--output={}", target.display());
    assert!(gs.log("demo", &rev, 5, None).is_err());
    assert!(gs.resolve("demo", &rev).is_err());
    assert!(gs.create_branch("demo", "x", &rev).is_err());
    assert!(!target.exists(), "git log --output wrote the file");

    // A branch that already has such a name (from an import: git itself lets update-ref make
    // one) is only ever passed as refs/heads/..., and isn't taken for a pull request. (git runs
    // in the repository, so `--output=written` would write the file there.)
    let p = gs.path("demo").unwrap();
    let main = tip(&p, "main");
    let weird = "--output=written";
    git(&p, &["update-ref", &format!("refs/heads/{weird}"), &main]);
    assert!(gs.branches("demo").unwrap().iter().any(|b| b.name == weird));
    let e = gs
        .open_pr("demo", weird, "main", "", "", None)
        .unwrap_err()
        .to_string();
    assert!(e.starts_with("Not a usable branch name"), "{e}");
    gs.log("demo", &format!("refs/heads/{weird}"), 5, None)
        .unwrap();
    gs.open_pr("demo", "main", "", "", "", None).unwrap_err();
    assert!(!p.join("written").exists());
}

#[test]
fn new_branch_names_as_git_checks_them() {
    let (_keep, tmp) = tmp();
    let gs = store(&tmp.join("data"));
    gs.create("demo", "", "main").unwrap();
    for bad in ["-f", "--orphan", "a.lock", "a/.b", "HEAD", "a@{1}"] {
        let e = gs
            .create_branch("demo", bad, "main")
            .unwrap_err()
            .to_string();
        assert!(e.starts_with("Not a usable branch name"), "{bad}: {e}");
    }
    let e = gs
        .clone_into("demo", &tmp.join("w"), "main", "-b", "a", "a@a")
        .unwrap_err()
        .to_string();
    assert!(e.starts_with("Not a usable branch name"), "{e}");
}

#[test]
fn a_link_as_the_bundle_is_refused() {
    let (_keep, tmp) = tmp();
    let gs = store(&tmp.join("data"));
    let real = handed_back(&gs, &tmp);
    let link = tmp.join("link.bundle");
    symlink(&real, &link).unwrap();
    let e = gs
        .import_session_branch("demo", &link, "session/s1/work", "s1")
        .unwrap_err()
        .to_string();
    assert!(e.contains("link"), "{e}");
    assert!(
        tip(&gs.path("demo").unwrap(), "session/s1/work").is_empty(),
        "nothing was fetched"
    );
    // The file itself is taken.
    gs.import_session_branch("demo", &real, "session/s1/work", "s1")
        .unwrap();
}

#[test]
fn a_fifo_or_a_folder_as_the_bundle_is_refused_without_waiting() {
    let (_keep, tmp) = tmp();
    let gs = store(&tmp.join("data"));
    handed_back(&gs, &tmp);
    let fifo = tmp.join("fifo.bundle");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &fifo,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    let t = Instant::now();
    let e = gs
        .import_session_branch("demo", &fifo, "session/s1/work", "s1")
        .unwrap_err()
        .to_string();
    assert!(e.contains("plain file"), "{e}");
    assert!(
        t.elapsed() < Duration::from_secs(5),
        "opening the FIFO waited for a writer"
    );
    std::fs::create_dir(tmp.join("dir.bundle")).unwrap();
    let e = gs
        .import_session_branch("demo", &tmp.join("dir.bundle"), "session/s1/work", "s1")
        .unwrap_err()
        .to_string();
    assert!(e.contains("plain file"), "{e}");
}

#[test]
fn a_bundle_too_large_is_refused() {
    let (_keep, tmp) = tmp();
    let gs = store(&tmp.join("data"));
    handed_back(&gs, &tmp);
    let big = tmp.join("big.bundle");
    // Sparse: no disk is used.
    std::fs::File::create(&big)
        .unwrap()
        .set_len(512 * 1024 * 1024 + 1)
        .unwrap();
    let e = gs
        .import_session_branch("demo", &big, "session/s1/work", "s1")
        .unwrap_err()
        .to_string();
    assert_eq!(e, "The bundle is larger than 512 MB");
}

#[test]
fn only_the_sessions_branch_is_taken_from_its_bundle() {
    let (_keep, tmp) = tmp();
    let gs = store(&tmp.join("data"));
    gs.create("demo", "", "main").unwrap();
    let work = tmp.join("work");
    gs.clone_into("demo", &work, "main", "session/s1/work", "s1", "s1@local")
        .unwrap();
    commit(&work, "a.txt", "a\n", "a");
    // The agent also bundles a main of its own and a branch of another session.
    git(&work, &["branch", "-f", "main"]);
    git(&work, &["branch", "session/s2/work"]);
    let b = tmp.join("s1.bundle");
    bundle(&work, &b, &["session/s1/work", "main", "session/s2/work"]);
    let p = gs.path("demo").unwrap();
    let main_before = tip(&p, "main");
    let sha = gs
        .import_session_branch("demo", &b, "session/s1/work", "s1")
        .unwrap();
    assert_eq!(tip(&p, "session/s1/work"), sha);
    assert_eq!(tip(&p, "main"), main_before, "main was left alone");
    assert!(
        tip(&p, "session/s2/work").is_empty(),
        "another session's branch wasn't taken"
    );
    // Nor the session's own id made to reach further.
    let e = gs
        .import_session_branch("demo", &b, "session/../main", "..")
        .unwrap_err()
        .to_string();
    assert!(
        e.starts_with("Not a session id") || e.starts_with("Not a usable"),
        "{e}"
    );
}

#[test]
fn a_folder_in_the_data_folder_isnt_imported() {
    let (_keep, tmp) = tmp();
    let data = tmp.join("data");
    let gs = store(&data);
    std::fs::create_dir_all(data.join("keys")).unwrap();
    std::fs::write(data.join("keys/secret"), "s3cret").unwrap();
    for folder in [data.clone(), data.join("keys"), data.join("git")] {
        let e = gs
            .import_folder("x", folder.to_str().unwrap(), "")
            .unwrap_err()
            .to_string();
        assert!(e.contains("data folder"), "{e}");
    }
    // Not through a link either, nor with `..`.
    symlink(data.join("keys"), tmp.join("innocent")).unwrap();
    let e = gs
        .import_folder("x", tmp.join("innocent").to_str().unwrap(), "")
        .unwrap_err()
        .to_string();
    assert!(e.contains("data folder"), "{e}");
    let e = gs
        .import_folder(
            "x",
            &format!("{}/elsewhere/../data/keys", tmp.display()),
            "",
        )
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("data folder") || e.contains("isn't a folder"),
        "{e}"
    );
    assert!(!gs.exists("x"));
}

#[test]
fn a_plain_import_leaves_out_a_data_folder_inside_it() {
    let (_keep, tmp) = tmp();
    let project = tmp.join("project");
    let data = project.join(".data");
    let gs = store(&data);
    std::fs::write(project.join("main.py"), "print(1)\n").unwrap();
    std::fs::create_dir_all(data.join("keys")).unwrap();
    std::fs::write(data.join("keys/secret"), "s3cret").unwrap();
    gs.import_folder("proj", project.to_str().unwrap(), "")
        .unwrap();
    let files = git(
        &gs.path("proj").unwrap(),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert_eq!(files, "main.py", "only the project's own files");
}

#[test]
fn an_agent_asks_and_a_person_merges() {
    let (_keep, tmp) = tmp();
    let gs = store(&tmp.join("data"));
    let b = handed_back(&gs, &tmp);
    gs.import_session_branch("demo", &b, "session/s1/work", "s1")
        .unwrap();
    let pr = gs
        .open_pr(
            "demo",
            "session/s1/work",
            "main",
            "Add hello",
            "",
            Some("s1"),
        )
        .unwrap();
    let id = pr["id"].as_i64().unwrap();
    assert!(pr["merge_request"].is_null(), "{pr}");
    let p = gs.path("demo").unwrap();
    let main_before = tip(&p, "main");

    let e = gs
        .request_merge(id, "session s1", "   ")
        .unwrap_err()
        .to_string();
    assert!(e.contains("what the user said"), "{e}");
    let asked = gs
        .request_merge(id, "session s1", "  please   merge it ")
        .unwrap();
    assert_eq!(asked["state"], "open", "asking merges nothing");
    assert_eq!(tip(&p, "main"), main_before);
    assert_eq!(asked["merge_request"]["by"], "session s1");
    assert_eq!(asked["merge_request"]["asked"], "please merge it");
    assert!(asked["merge_request"]["at"].as_f64().unwrap() > 0.0);

    // The person's click: merged, the request cleared, the merge credited as asked.
    let merged = gs.merge(id, None).unwrap();
    assert_eq!(merged["state"], "merged");
    assert!(merged["merge_request"].is_null());
    assert_eq!(
        merged["merged_by"],
        "you, as asked by the agent in session s1: please merge it"
    );
    assert_ne!(tip(&p, "main"), main_before);

    // Without a request, a person's merge says nothing more.
    let w2 = tmp.join("w2");
    gs.clone_into("demo", &w2, "main", "session/s1/two", "s1", "s1@local")
        .unwrap();
    commit(&w2, "two.txt", "2\n", "two");
    let b2 = tmp.join("two.bundle");
    bundle(&w2, &b2, &["session/s1/two"]);
    gs.import_session_branch("demo", &b2, "session/s1/two", "s1")
        .unwrap();
    let pr2 = gs
        .open_pr("demo", "session/s1/two", "main", "", "", Some("s1"))
        .unwrap();
    let merged = gs.merge(pr2["id"].as_i64().unwrap(), None).unwrap();
    assert!(merged["merged_by"].is_null());
    let e = gs
        .request_merge(pr2["id"].as_i64().unwrap(), "session s1", "merge")
        .unwrap_err()
        .to_string();
    assert_eq!(e, "Only an open pull request can be merged");
}

#[test]
fn a_merge_request_is_declined_dropped_or_refused() {
    let (_keep, tmp) = tmp();
    let gs = store(&tmp.join("data"));
    let b = handed_back(&gs, &tmp);
    gs.import_session_branch("demo", &b, "session/s1/work", "s1")
        .unwrap();
    let id = gs
        .open_pr("demo", "session/s1/work", "main", "", "", Some("s1"))
        .unwrap()["id"]
        .as_i64()
        .unwrap();

    let e = gs.decline_merge_request(id).unwrap_err().to_string();
    assert!(e.starts_with("No merge was asked for"), "{e}");
    gs.request_merge(id, "session s1", "merge").unwrap();
    let declined = gs.decline_merge_request(id).unwrap();
    assert!(
        declined["merge_request"].is_null() && declined["state"] == "open",
        "{declined}"
    );

    // New commits on the branch: the request was for the old ones, so it goes.
    gs.request_merge(id, "session s1", "merge").unwrap();
    gs.open_pr("demo", "session/s1/work", "main", "", "", Some("s1"))
        .unwrap();
    assert!(
        gs.pull_request(id).unwrap().merge_request.is_some(),
        "the same commits: kept"
    );
    let work = tmp.join("work");
    commit(&work, "more.txt", "more\n", "more");
    bundle(&work, &b, &["session/s1/work"]);
    gs.import_session_branch("demo", &b, "session/s1/work", "s1")
        .unwrap();
    let updated = gs
        .open_pr("demo", "session/s1/work", "main", "", "", Some("s1"))
        .unwrap();
    assert!(updated["merge_request"].is_null(), "{updated}");

    // Closing drops it.
    gs.request_merge(id, "session s1", "merge").unwrap();
    let closed = gs.set_state(id, PrState::Closed).unwrap();
    assert!(closed["merge_request"].is_null());

    // Nothing to merge: refused at once, so the agent hears of it.
    let p = gs.path("demo").unwrap();
    let main = tip(&p, "main");
    git(&p, &["update-ref", "refs/heads/same", &main]);
    let same = gs
        .open_pr("demo", "same", "session/s1/work", "", "", None)
        .unwrap();
    let e = gs
        .request_merge(same["id"].as_i64().unwrap(), "session s1", "merge")
        .unwrap_err()
        .to_string();
    assert!(e.contains("already has every commit"), "{e}");
}

#[test]
fn a_database_of_the_python_server_opens_as_it_is() {
    let (_keep, tmp) = tmp();
    let data = tmp.join("data");
    std::fs::create_dir_all(data.join("git")).unwrap();
    let db = jardin_store::Db::open(&data.join("state.db")).unwrap();
    // The tables as an older Python server made them: no merged_by, no merge_request.
    db.with(|c| {
        c.execute_batch(
            "create table repos(name text primary key, description text not null default '', created real);
             create table pull_requests(
               id integer primary key autoincrement, repo text not null, number integer not null,
               title text not null, body text not null default '', source text not null, target text not null,
               state text not null default 'open', session text, created real, updated real,
               merged_at real, merge_commit text, head text);
             insert into pull_requests(repo, number, title, source, target, state, created, updated)
               values('demo', 1, 'old', 'dev', 'main', 'closed', 1.5, 2.5);",
        )
    })
    .unwrap();
    let gs = GitStore::new(&data, db).unwrap();
    let pr = gs.pull_request(1).unwrap();
    assert_eq!(
        (pr.title.as_str(), pr.state, pr.merged_by, pr.merge_request),
        ("old", PrState::Closed, None, None)
    );
    assert_eq!(gs.prs().unwrap()[0]["updated"], 2.5);
}

#[test]
fn a_failed_import_leaves_nothing_behind() {
    let (_keep, tmp) = tmp();
    let gs = store(&tmp.join("data"));
    assert!(gs.import_bundle("bad", b"not a bundle", "").is_err());
    // A git repository without a commit yet.
    let empty = tmp.join("empty");
    std::fs::create_dir(&empty).unwrap();
    git(&empty, &["init", "-q"]);
    let e = gs
        .import_folder("empty", empty.to_str().unwrap(), "")
        .unwrap_err()
        .to_string();
    assert!(e.contains("has no branches with commits"), "{e}");
    let left: Vec<_> = std::fs::read_dir(gs.root())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");
    assert!(gs.repos().unwrap().is_empty());
}
