use healix_storage::Db;

#[test]
fn history_reads_only_the_requested_page_and_validates_it() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Db::open(&dir.path().join("history"))?;
    db.exec("INSERT INTO sessions(id,created_at,updated_at) VALUES('a','1','1')", [])?;
    for i in 1..=6 {
        db.message_tx("a", &i.to_string(), |_, put| put("user", "1"))?;
    }
    db.exec("UPDATE messages SET body='@jsonl1/broken' WHERE seq=1", [])?;
    db.exec("UPDATE messages SET short='short',active=0 WHERE seq=3", [])?;
    db.exec("UPDATE messages SET rewound=1 WHERE seq=4", [])?;
    assert_eq!(db.history_page("a", i64::MAX, 2)?, [(5, "5".into()), (6, "6".into())]);
    assert_eq!(db.history_page("a", 5, 2)?, [(2, "2".into()), (3, "3".into())]);
    assert!(db.history_page("a", 2, 1).is_err());
    assert!(db.messages("a", false).is_err());
    Ok(())
}
