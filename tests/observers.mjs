import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {runInNewContext} from "node:vm";

for (const name of ["queue", "subagents"]) {
    const path = new URL(`../src/harnesses/claude/capabilities/conversation/${name}_observe.js`, import.meta.url);
    const observe = runInNewContext(`(${readFileSync(path, "utf8")})`, {setTimeout, clearTimeout});
    let value, count = 0, fail = false, synchronous = false;
    const source = {
        subscribe(listener) {
            if (synchronous) {
                fail = true;
                listener();
            }
            return () => { count++; };
        },
        getState() {
            if (fail) throw Error("unavailable");
            return {runningSubagents: value};
        },
        getCommandQueueSnapshot() {
            return [{value: String(this.getState().runningSubagents)}];
        },
    };
    const memoizedProps = {session: {}, store: source, messageQueue: source};
    const start = () => observe.call({container: {current: {memoizedProps}}});
    value = 0;
    const subscription = start();
    for (value = 1; value <= 128; value++) subscription.listener();
    assert.equal((await subscription.next()).error, "subscription queue overflow");
    assert.equal(count, 1);
    synchronous = true;
    assert.match(start().error, /invalid .*snapshot/);
    assert.equal(count, 2);
    synchronous = fail = false;
    const active = start();
    await active.next();
    const pending = active.next();
    fail = true;
    active.listener();
    assert.match((await pending).error, /invalid .*snapshot/);
    assert.equal(count, 3);
}
