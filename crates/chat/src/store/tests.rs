use std::sync::Arc;

use serde_json::json;

use super::*;
use crate::testing::FakeClock;

fn store() -> (ChatStore, Arc<FakeClock>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1000.0));
    let s = ChatStore::new(Db::memory().unwrap(), dir.path(), clock.clone()).unwrap();
    (s, clock, dir)
}

fn settings(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn answer(s: &ChatStore, chat: &str, status: Status) -> Message {
    s.message_add(chat, Role::Model, "", &[], status, &Map::new())
        .unwrap()
}

#[test]
fn message_states_and_summaries() {
    let (s, clock, _d) = store();
    let c = s
        .chat_create("New chat", &settings(json!({"model": "m1"})), None, None, 0)
        .unwrap();
    assert_eq!(s.chat_summaries(None).unwrap()[0].state, "empty");
    let u = s
        .message_add(&c.id, Role::User, "hi", &[], Status::Sent, &Map::new())
        .unwrap();
    let a = answer(&s, &c.id, Status::Queued);
    assert_eq!((u.seq, a.seq), (1, 2));
    let sum = &s.chat_summaries(Some(std::slice::from_ref(&c.id))).unwrap()[0];
    assert_eq!(
        (sum.state.as_str(), sum.count, sum.provider.as_str()),
        ("queued", 2, "aistudio")
    );
    assert_eq!(sum.model, json!("m1"));
    clock.advance(5.0);
    let m = s
        .message_update(&a.id, MessagePatch::status(Status::Running).tries(1))
        .unwrap()
        .unwrap();
    assert_eq!((m.status, m.tries, m.updated), (Status::Running, 1, 1005.0));
    assert_eq!(s.queue_counts().unwrap(), settings(json!({"running": 1})));
    // A restart puts it back in the queue.
    assert_eq!(s.recover_interrupted().unwrap(), vec![a.id.clone()]);
    let m = s.message(&a.id).unwrap().unwrap();
    assert_eq!(
        (m.status, m.error_kind.as_deref()),
        (Status::Retrying, Some("network"))
    );
    assert_eq!(m.next_try_at, Some(1005.0));
    let m = s
        .message_update(
            &a.id,
            MessagePatch::status(Status::Done)
                .text("answer")
                .error(None, None)
                .next_try_at(None),
        )
        .unwrap()
        .unwrap();
    assert_eq!((m.error.as_deref(), m.next_try_at), (None, None));
    assert_eq!(s.chat_summaries(None).unwrap()[0].state, "done");
    assert_eq!(s.chat_summaries(Some(&[])).unwrap(), vec![]);
    for st in Status::ALL {
        assert_eq!(Status::parse(st.as_str()), Some(st));
    }
    assert!(
        Status::Held.pending()
            && !Status::Held.active()
            && Status::Retrying.active()
            && !Status::Done.pending()
    );
}

#[test]
fn next_runnable_order() {
    let (s, clock, _d) = store();
    let batch = s
        .chat_create("b", &Map::new(), Some("B"), Some("1"), 1)
        .unwrap();
    clock.advance(1.0);
    let mine = s
        .chat_create(
            "mine",
            &settings(json!({"provider": "gemini"})),
            None,
            None,
            0,
        )
        .unwrap();
    let held = answer(&s, &batch.id, Status::Held);
    assert_eq!(
        s.next_runnable(clock.now()).unwrap(),
        None,
        "held answers wait for their batch"
    );
    let b1 = s
        .message_update(&held.id, MessagePatch::status(Status::Queued))
        .unwrap()
        .unwrap();
    clock.advance(1.0);
    let m1 = answer(&s, &mine.id, Status::Queued);
    let m2 = answer(&s, &mine.id, Status::Queued);
    // Your chats (priority 0) before batch chats (priority 1), though the batch answer is older.
    assert_eq!(s.next_runnable(clock.now()).unwrap().unwrap().id, m1.id);
    // Never one behind an unfinished answer of its chat.
    s.message_update(&m1.id, MessagePatch::status(Status::Running))
        .unwrap();
    assert_eq!(s.next_runnable(clock.now()).unwrap().unwrap().id, b1.id);
    // A retry waits for its time.
    s.message_update(&m1.id, MessagePatch::status(Status::Done))
        .unwrap();
    s.message_update(
        &m2.id,
        MessagePatch::status(Status::Retrying).next_try_at(Some(clock.now() + 30.0)),
    )
    .unwrap();
    assert_eq!(s.next_runnable(clock.now()).unwrap().unwrap().id, b1.id);
    assert_eq!(s.next_wakeup().unwrap(), Some(clock.now() + 30.0));
    assert_eq!(
        s.next_runnable(clock.now() + 31.0).unwrap().unwrap().id,
        m2.id
    );
    // The provider comes along, and the caller can pass over a site.
    let r = s
        .runnable(clock.now() + 31.0, |r| {
            r.provider.as_deref() != Some("gemini")
        })
        .unwrap()
        .unwrap();
    assert_eq!((r.message.id, r.provider), (b1.id.clone(), None));
    // Older first within a priority.
    clock.advance(1.0);
    let other = s.chat_create("other", &Map::new(), None, None, 0).unwrap();
    let o1 = answer(&s, &other.id, Status::Queued);
    assert_eq!(
        s.next_runnable(clock.now() + 30.0).unwrap().unwrap().id,
        m2.id
    );
    s.message_update(&m2.id, MessagePatch::status(Status::Cancelled))
        .unwrap();
    assert_eq!(s.next_runnable(clock.now()).unwrap().unwrap().id, o1.id);
}

#[test]
fn seq_is_taken_in_the_insert() {
    let (s, _clock, _d) = store();
    let c = s.chat_create("c", &Map::new(), None, None, 0).unwrap();
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let s = s.clone();
            let id = c.id.clone();
            std::thread::spawn(move || {
                for _ in 0..25 {
                    s.message_add(&id, Role::User, "x", &[], Status::Sent, &Map::new())
                        .unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    let seqs: Vec<i64> = s.messages(&c.id).unwrap().iter().map(|m| m.seq).collect();
    assert_eq!(seqs, (1..=200).collect::<Vec<_>>());
}

#[test]
fn editing_and_deleting() {
    let (s, _clock, _d) = store();
    let c = s.chat_create("c", &Map::new(), None, None, 0).unwrap();
    for i in 0..4 {
        s.message_add(
            &c.id,
            Role::User,
            &format!("m{i}"),
            &[],
            Status::Sent,
            &Map::new(),
        )
        .unwrap();
    }
    let gone = s.messages_delete_after(&c.id, 2).unwrap();
    assert_eq!(gone.len(), 2);
    assert_eq!(
        s.message_add(&c.id, Role::User, "again", &[], Status::Sent, &Map::new())
            .unwrap()
            .seq,
        3
    );
    let c2 = s
        .chat_update(&c.id, Some("t"), Some(&settings(json!({"x": 1}))))
        .unwrap()
        .unwrap();
    assert_eq!(
        (c2.title.as_str(), c2.settings.get("x")),
        ("t", Some(&json!(1)))
    );
    s.chat_delete(&c.id).unwrap();
    assert!(s.chat(&c.id).unwrap().is_none() && s.messages(&c.id).unwrap().is_empty());
}

#[test]
fn files_by_content() {
    let (s, clock, _d) = store();
    let a = s
        .file_add("a.txt", "text/plain", b"hello", "upload")
        .unwrap();
    assert_eq!(a.id.len(), 32);
    assert!(s.file_exists(&a.id));
    assert_eq!(s.file_bytes(&a.id).unwrap(), b"hello");
    // The same bytes from a tool keep the upload's name and origin.
    clock.advance(1.0);
    s.file_add("tool.txt", "text/plain", b"hello", "tool")
        .unwrap();
    let f = s.file(&a.id).unwrap().unwrap();
    assert_eq!(
        (f.name.as_str(), f.origin.as_str(), f.used),
        ("a.txt", "upload", Some(1001.0))
    );
    let t = s.file_add("t.png", "image/png", b"png", "tool").unwrap();
    assert_eq!(
        s.recent_files(10).unwrap().len(),
        1,
        "tool files aren't in the list"
    );
    // ... until you upload the same bytes.
    clock.advance(1.0);
    s.file_add("mine.png", "image/png", b"png", "upload")
        .unwrap();
    assert_eq!(s.recent_files(10).unwrap()[0].id, t.id);
    assert!(s.file_forget(&a.id).unwrap());
    assert!(!s.file_exists(&a.id));
    assert!(PublicFile::from(&s.file(&a.id).unwrap().unwrap()).forgotten);
    assert_eq!(s.recent_files(10).unwrap().len(), 1);
    assert!(!s.file_forget("nope").unwrap());
    assert!(!s.file_exists("../state.db"));
    // Forgotten bytes uploaded again come back.
    s.file_add("a.txt", "text/plain", b"hello", "upload")
        .unwrap();
    assert!(s.file(&a.id).unwrap().unwrap().forgotten.is_none() && s.file_exists(&a.id));
}

#[test]
fn batches() {
    let (s, _clock, _d) = store();
    let b = s
        .batch_add(
            "root",
            "Title",
            &json!({"x": 1}),
            &["w".into()],
            b"sealed",
            &settings(json!({"model": "m"})),
        )
        .unwrap();
    assert_eq!(s.batch_archive(&b.id).unwrap(), b"sealed");
    let mut chats = vec![];
    for conv in ["2", "1"] {
        let c = s
            .chat_create(conv, &b.settings, Some(&b.id), Some(conv), 1)
            .unwrap();
        s.message_add(&c.id, Role::User, "q", &[], Status::Sent, &Map::new())
            .unwrap();
        answer(&s, &c.id, Status::Held);
        chats.push(c.id);
    }
    assert_eq!(
        s.batch_chats(&b.id)
            .unwrap()
            .iter()
            .map(|c| c.batch_conv.clone().unwrap())
            .collect::<Vec<_>>(),
        ["1", "2"]
    );
    assert_eq!(
        s.batch_counts(&b.id).unwrap(),
        settings(json!({"held": 2, "total": 2}))
    );
    assert_eq!(
        s.batch_move(&b.id, &[Status::Held], Status::Queued)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        s.batch_counts(&b.id).unwrap(),
        settings(json!({"queued": 2, "total": 2}))
    );
    s.batch_set_settings(&b.id, &settings(json!({"model": "n"})))
        .unwrap();
    assert_eq!(
        s.chat(&chats[0]).unwrap().unwrap().settings.get("model"),
        Some(&json!("n"))
    );
    assert_eq!(s.batches().unwrap().len(), 1);
    assert_eq!(s.batch_delete(&b.id).unwrap().len(), 2);
    assert!(s.batch(&b.id).unwrap().is_none() && s.chat(&chats[0]).unwrap().is_none());
    assert!(s.batch_archive(&b.id).is_err());
}

#[test]
fn opens_a_database_the_python_server_made() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.db");
    {
        // The schema as the first release left it: no batch settings, no file origins.
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "create table chats(id text primary key, title text not null, created real, updated real,
               settings text not null default '{}', batch_id text, batch_conv text, priority integer not null default 0);
             create table messages(id text primary key, chat_id text not null, seq integer not null,
               role text not null, text text not null default '', attachments text not null default '[]',
               status text not null, error text, error_kind text, tries integer not null default 0,
               next_try_at real, meta text not null default '{}', created real, updated real);
             create table files(id text primary key, name text, type text, size integer, created real);
             create table batches(id text primary key, name text, title text, created real, manifest text,
               warnings text not null default '[]');
             create table kv(key text primary key, value text);
             insert into chats values('c1','Batch chat',1,1,'{}','b1','x',1);
             insert into chats values('c2','Mine',1,1,'{\"provider\":\"gemini\"}',null,null,0);
             insert into messages values('m1','c1',1,'user','q','[\"f1\"]','sent',null,null,0,null,'{}',1,1);
             insert into messages values('m2','c2',1,'user','q','[\"f2\"]','sent',null,null,0,null,'{}',1,1);
             insert into messages values('m3','c2',2,'model','a','[]','done',null,null,1,null,'{\"ms\":5}',1,2);
             insert into files values('f1','in.png','image/png',3,1);
             insert into files values('f2','mine.txt','text/plain',3,1);
             insert into batches values('b1','root','Title',1,'{}','[]');
             insert into kv values('runner','{\"max_tabs\": 3}');",
        )
        .unwrap();
    }
    let s = ChatStore::new(
        Db::open(&path).unwrap(),
        dir.path(),
        Arc::new(FakeClock::at(5.0)),
    )
    .unwrap();
    assert_eq!(s.file("f1").unwrap().unwrap().origin, "batch");
    assert_eq!(s.file("f2").unwrap().unwrap().origin, "upload");
    assert!(s.batch("b1").unwrap().unwrap().settings.is_empty());
    assert_eq!(s.messages("c2").unwrap()[1].meta.get("ms"), Some(&json!(5)));
    assert_eq!(s.kv("runner"), Some(json!({"max_tabs": 3})));
    // Opening it again changes nothing.
    drop(s);
    let s = ChatStore::new(
        Db::open(&path).unwrap(),
        dir.path(),
        Arc::new(FakeClock::at(5.0)),
    )
    .unwrap();
    assert_eq!(s.chat_summaries(None).unwrap().len(), 2);
}
