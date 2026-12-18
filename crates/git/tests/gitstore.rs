//! Repositories, branches and pull requests on temporary repositories: the Python server's
//! `tests/test_gitstore.py`, check for check (42 of them).

mod common;

use common::{Checks, bundle, commit, git, store, tip, tmp, try_git};
use jardin_git::{PrState, RemoteAction, RepoDetail, UserGit};
use serde_json::Value;

fn branch_names(r: &jardin_git::Repo) -> Vec<String> {
    match &r.detail {
        RepoDetail::Full { branches, .. } => branches.iter().map(|b| b.name.clone()).collect(),
        RepoDetail::Light { .. } => vec![],
    }
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

fn id(pr: &Value) -> i64 {
    pr["id"].as_i64().unwrap()
}

#[test]
fn repositories_branches_and_pull_requests() {
    let (_keep, tmp) = tmp();
    let mut c = Checks::default();
    let gs = store(&tmp.join("data"));

    let r = gs.create("demo", "a test", "main").unwrap();
    c.check(
        "create: an empty first commit on main",
        r.default == "main" && branch_names(&r) == ["main"],
        &r,
    );
    c.raises(
        "names are checked",
        gs.create("../x", "", "main"),
        "repository name",
    );
    c.raises(
        "no two of a name",
        gs.create("demo", "", "main"),
        "already exists",
    );

    // Import a folder that is a git repository, and one that isn't.
    let src = tmp.join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "trunk"]);
    commit(&src, "a.txt", "one\n", "first");
    git(&src, &["checkout", "-q", "-b", "feature"]);
    commit(&src, "b.txt", "two\n", "second");
    let imp = gs
        .import_folder("imported", src.to_str().unwrap(), "")
        .unwrap();
    c.check(
        "import a git folder: its branches",
        sorted(branch_names(&imp)) == ["feature", "trunk"],
        &imp,
    );
    let plain = tmp.join("plain");
    std::fs::create_dir_all(plain.join("sub")).unwrap();
    std::fs::write(plain.join("sub/x.py"), "print(1)\n").unwrap();
    let p2 = gs
        .import_folder("plain", plain.to_str().unwrap(), "")
        .unwrap();
    c.check(
        "import a plain folder: one commit on main",
        branch_names(&p2) == ["main"],
        &p2,
    );
    let files = git(
        &gs.path("plain").unwrap(),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    c.check(
        "  with its files",
        files.lines().any(|l| l == "sub/x.py"),
        &files,
    );

    // Bundle import.
    let b = tmp.join("b.bundle");
    bundle(&src, &b, &["--all"]);
    let fb = gs
        .import_bundle("frombundle", &std::fs::read(&b).unwrap(), "")
        .unwrap();
    c.check(
        "import a bundle",
        sorted(branch_names(&fb)) == ["feature", "trunk"],
        &fb,
    );

    // Branches.
    gs.create_branch("demo", "dev", "main").unwrap();
    c.raises(
        "no duplicate branch",
        gs.create_branch("demo", "dev", "main"),
        "already exists",
    );
    c.raises(
        "bad branch names refused",
        gs.create_branch("demo", "a..b", "main"),
        "usable branch",
    );
    c.raises(
        "the default branch stays",
        gs.delete_branch("demo", "main"),
        "default branch",
    );

    // A session works in a clone and hands back a bundle; a pull request is opened and merged.
    let work = tmp.join("work");
    gs.clone_into(
        "demo",
        &work,
        "main",
        "session/s1/work",
        "Session s1",
        "s1@local",
    )
    .unwrap();
    commit(&work, "hello.txt", "hello\n", "add hello");
    let sb = tmp.join("s1.bundle");
    bundle(&work, &sb, &["session/s1/work"]);
    c.raises(
        "only the session's own branches",
        gs.import_session_branch("demo", &sb, "session/s2/work", "s1"),
        "only hand back",
    );
    c.raises(
        "the branch must be in the bundle",
        gs.import_session_branch("demo", &sb, "session/s1/other", "s1"),
        "doesn't have",
    );
    gs.import_session_branch("demo", &sb, "session/s1/work", "s1")
        .unwrap();
    let pr = gs
        .open_pr(
            "demo",
            "session/s1/work",
            "main",
            "Add hello",
            "body",
            Some("s1"),
        )
        .unwrap();
    c.check(
        "a pull request is #1, open",
        pr["number"] == 1 && pr["state"] == "open",
        &pr,
    );
    let again = gs
        .open_pr("demo", "session/s1/work", "main", "Add hello (2)", "", None)
        .unwrap();
    c.check(
        "opening again updates the same one",
        again["id"] == pr["id"] && again["title"] == "Add hello (2)",
        &again,
    );
    let d = gs.pr_detail(id(&pr)).unwrap();
    let subjects: Vec<&str> = d["commits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["subject"].as_str().unwrap())
        .collect();
    c.check(
        "detail: its commit and diff",
        subjects == ["add hello"] && d["patch"].as_str().unwrap().contains("+hello"),
        &d["patch"],
    );
    c.check(
        "fast-forward possible",
        d["mergeable"]["kind"] == "fast-forward",
        &d["mergeable"],
    );

    // Meanwhile main moves: a real merge.
    gs.create_branch("demo", "other", "main").unwrap();
    let w2 = tmp.join("w2");
    gs.clone_into(
        "demo",
        &w2,
        "main",
        "session/s2/work",
        "Session s2",
        "s2@local",
    )
    .unwrap();
    commit(&w2, "other.txt", "x\n", "other change");
    let b2 = tmp.join("s2.bundle");
    bundle(&w2, &b2, &["session/s2/work"]);
    gs.import_session_branch("demo", &b2, "session/s2/work", "s2")
        .unwrap();
    let pr2 = gs
        .open_pr("demo", "session/s2/work", "main", "Other", "", None)
        .unwrap();
    gs.merge(id(&pr2), None).unwrap();
    c.check(
        "first merge: fast-forward",
        gs.pull_request(id(&pr2)).unwrap().state == PrState::Merged,
        (),
    );
    let m = gs.pr_detail(id(&pr)).unwrap()["mergeable"].clone();
    c.check("then a merge commit is needed", m["kind"] == "merge", &m);
    gs.merge(id(&pr), None).unwrap();
    let log = gs.log("demo", "main", 5, None).unwrap();
    c.check(
        "merge commit on main",
        log[0].subject.starts_with("Merge pull request #1"),
        &log,
    );
    let md = gs.pr_detail(id(&pr)).unwrap();
    c.check(
        "a merged request still shows its diff",
        md["patch"].as_str().unwrap().contains("+hello") && md["state"] == "merged",
        md.get("error"),
    );
    c.raises(
        "merging twice is refused",
        gs.merge(id(&pr), None),
        "open pull request",
    );

    // A conflict.
    let (w3, w4) = (tmp.join("w3"), tmp.join("w4"));
    gs.clone_into("demo", &w3, "main", "session/s3/work", "s3", "s3@l")
        .unwrap();
    gs.clone_into("demo", &w4, "main", "session/s4/work", "s4", "s4@l")
        .unwrap();
    commit(&w3, "hello.txt", "from three\n", "three");
    commit(&w4, "hello.txt", "from four\n", "four");
    for (w, s) in [(&w3, "s3"), (&w4, "s4")] {
        let bb = tmp.join(format!("{s}.bundle"));
        let branch = format!("session/{s}/work");
        bundle(w, &bb, &[&branch]);
        gs.import_session_branch("demo", &bb, &branch, s).unwrap();
    }
    let p3 = gs
        .open_pr("demo", "session/s3/work", "main", "three", "", None)
        .unwrap();
    let p4 = gs
        .open_pr("demo", "session/s4/work", "main", "four", "", None)
        .unwrap();
    gs.merge(id(&p3), None).unwrap();
    let m4 = gs.pr_detail(id(&p4)).unwrap()["mergeable"].clone();
    c.check(
        "conflict found, with its file",
        m4["kind"] == "conflict"
            && m4["files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f == "hello.txt"),
        &m4,
    );
    c.raises(
        "a conflicting request isn't merged",
        gs.merge(id(&p4), None),
        "rebase",
    );
    gs.set_state(id(&p4), PrState::Closed).unwrap();
    c.check(
        "closed",
        gs.pull_request(id(&p4)).unwrap().state == PrState::Closed,
        (),
    );
    gs.open_pr("demo", "dev", "main", "dev", "", None).unwrap();
    c.raises(
        "a branch with an open request stays",
        gs.delete_branch("demo", "dev"),
        "open pull request",
    );
    gs.set_default("demo", "dev").unwrap();
    c.check(
        "default changed",
        gs.repo("demo").unwrap().default == "dev",
        (),
    );
    let names: Vec<String> = gs.repos().unwrap().into_iter().map(|r| r.name).collect();
    c.check(
        "list of repositories",
        names == ["demo", "frombundle", "imported", "plain"],
        &names,
    );
    gs.delete("plain").unwrap();
    c.check("deleted", !gs.exists("plain"), ());

    c.finish(28);
}

/// Your remote: push and pull run your own git, with your configuration (a HOME of the test's
/// own here, whose .gitconfig is the only place the remote's URL means anything).
#[test]
fn your_remote() {
    let (_keep, tmp) = tmp();
    let mut c = Checks::default();
    let home = tmp.join("home");
    std::fs::create_dir(&home).unwrap();
    let gs = store(&tmp.join("data")).with_user_git(UserGit::discover().with_env("HOME", &home));
    gs.create("r", "", "main").unwrap();
    gs.create_branch("r", "dev", "main").unwrap();
    gs.create_branch("r", "session/s1/x", "main").unwrap();
    c.check(
        "the server's git isn't Nix's own",
        !gs.user_git().starts_with("/nix/store/"),
        gs.user_git(),
    );
    c.raises(
        "push without origin",
        gs.remote("r", RemoteAction::Push, &[], false),
        "no origin",
    );
    c.raises(
        "a URL that's an option",
        gs.set_origin("r", "--upload-pack=x"),
        "url",
    );
    c.raises("ext:: URLs", gs.set_origin("r", "ext::sh -c x"), "url");

    let remote = tmp.join("remote.git");
    git(
        &tmp,
        &[
            "init",
            "--bare",
            "-q",
            "-b",
            "main",
            remote.to_str().unwrap(),
        ],
    );
    // "mine:" means the remote only to your git config: the server's own git (no config) can't reach it.
    std::fs::write(
        home.join(".gitconfig"),
        format!(
            "[url \"{}/\"]\n\tinsteadOf = mine:\n[user]\n\tname = t\n\temail = t@t\n",
            tmp.display()
        ),
    )
    .unwrap();
    gs.set_origin("r", "mine:remote.git").unwrap();
    c.check(
        "origin set",
        gs.repo("r").unwrap().origin == "mine:remote.git",
        (),
    );
    let r = gs.path("r").unwrap();
    c.raises(
        "the server's own git doesn't use your config",
        try_git(&r, &["ls-remote", "origin"]),
        "",
    );
    let res = gs.remote("r", RemoteAction::Push, &[], false).unwrap();
    c.check(
        "push: the default branch, with your git",
        res.branches == ["main"]
            && tip(&remote, "main") == tip(&r, "main")
            && tip(&remote, "dev").is_empty(),
        &res,
    );
    c.raises(
        "push of a missing branch",
        gs.remote("r", RemoteAction::Push, &["nope".into()], false),
        "no branch",
    );
    let res = gs.remote("r", RemoteAction::Push, &[], true).unwrap();
    c.check(
        "push all: but the sessions' branches",
        !tip(&remote, "dev").is_empty() && tip(&remote, "session/s1/x").is_empty(),
        &res,
    );

    let other = tmp.join("other");
    git(
        &tmp,
        &[
            "clone",
            "-q",
            remote.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    commit(&other, "n.txt", "new\n", "from elsewhere");
    git(&other, &["push", "-q", "origin", "main"]);
    gs.remote("r", RemoteAction::Pull, &[], false).unwrap();
    c.check(
        "pull fast-forwards",
        tip(&r, "main") == tip(&other, "main"),
        (),
    );

    let w = tmp.join("w");
    gs.create_branch("r", "session/s2/y", "main").unwrap();
    gs.clone_into("r", &w, "main", "session/s2/y", "t", "t@t")
        .unwrap();
    commit(&w, "m.txt", "mine\n", "here");
    git(
        &w,
        &["push", "-q", r.to_str().unwrap(), "session/s2/y:main"],
    );
    let ours = tip(&r, "main");
    commit(&other, "n.txt", "newer\n", "there");
    git(&other, &["push", "-q", "origin", "main"]);
    c.raises(
        "a diverged branch isn't pulled over",
        gs.remote("r", RemoteAction::Pull, &[], false),
        "",
    );
    c.check("…and stays", tip(&r, "main") == ours, ());
    c.raises(
        "nor pushed over",
        gs.remote("r", RemoteAction::Push, &[], false),
        "",
    );
    gs.set_origin("r", "").unwrap();
    c.check(
        "origin removed",
        gs.repo("r").unwrap().origin.is_empty(),
        (),
    );

    c.finish(14);
}
