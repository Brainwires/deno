// Fills the isolate with node:sqlite iterators (each holds two
// `v8::Weak::with_finalizer` handles, ext/node_sqlite statement.rs and
// sql_tag_store.rs), some kept alive, most garbage, plus enough other garbage
// that a GC is likely to be marking, or to have run first-pass weak
// callbacks, when the isolate is torn down (denoland/rusty_v8#2084: a
// `Weak` dropped during isolate teardown freed data V8 still referenced).
import { DatabaseSync } from "node:sqlite";

export function fillWithIterators(rounds) {
  const db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE t (x INTEGER)");
  const insert = db.prepare("INSERT INTO t (x) VALUES (?)");
  for (let i = 0; i < 64; i++) insert.run(i);
  const sql = db.createTagStore(16);
  const live = [];
  let junk = null;
  for (let i = 0; i < rounds; i++) {
    const stmt = db.prepare("SELECT x FROM t WHERE x > ?");
    const it = stmt.iterate(i % 32);
    it.next();
    const tagged = sql.iterate`SELECT x FROM t WHERE x < ${i % 32}`;
    tagged.next();
    if (i % 8 === 0) live.push(stmt, it, tagged);
    junk = { prev: junk, data: new Array(256).fill(i) };
    if (i % 64 === 0) junk = null;
  }
  // Keep a partly consumed iterator of a statement that is still open.
  const open = db.prepare("SELECT x FROM t").iterate();
  open.next();
  live.push(open, db, sql);
  return live;
}
