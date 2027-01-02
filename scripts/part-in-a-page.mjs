// Calls a component that `mz build --lib` wrote and `--features page` built, the way a page's
// script does (RFC-0017 §11): room from `alloc`, the component's name and the input after each
// other, `step`, an answer that starts with its length, `done`.
//
//   node scripts/part-in-a-page.mjs <the .wasm of examples/components/parts/card_deck.mz>
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const { instance } = await WebAssembly.instantiate(
  readFileSync(process.argv[2]),
);
const { memory, alloc, step, done } = instance.exports;

/** What the component answers to one input. */
function ask(input) {
  const name = new TextEncoder().encode("card-deck");
  const bytes = new TextEncoder().encode(JSON.stringify(input));
  const length = name.length + bytes.length;
  const at = alloc(length);
  new Uint8Array(memory.buffer, at).set(name);
  new Uint8Array(memory.buffer, at + name.length).set(bytes);
  const answer = step(at, length, name.length);
  const said = new DataView(memory.buffer).getUint32(answer, true);
  const text = new TextDecoder().decode(
    new Uint8Array(memory.buffer, answer + 4, said),
  );
  done();
  return JSON.parse(text);
}

const props = { label: "Cities — “é”", card: [{}, {}, {}] };
let { state, view } = ask({ props });
assert.deepEqual(state, { front: 0, stacked: false });
assert.equal(view.v.at(-1), "1 of 3");

({ state } = ask({ props, state, action: { do: "stack" } }));
assert.equal(state.stacked, true);

// More taps than its memory would hold if it gave none of it back.
const before = memory.buffer.byteLength;
for (let tap = 1; tap <= 3000; tap += 1) {
  const answer = ask({ props, state, action: { do: "forward" } });
  assert.equal(answer.state.front, tap % 3);
  assert.equal(answer.event, "changed");
  assert.equal(answer.with, tap % 3);
  state = answer.state;
}
assert.equal(memory.buffer.byteLength, before);

// What a page can't say is an error it can read, and the next step still answers.
assert.ok(ask({ props, state, action: { do: "erase" } }).error);
assert.ok(ask({ props: {} }).error);
assert.equal(ask({ props }).view.v.at(-1), "1 of 3");

// It reads only the room it gave, as long as it was asked for, and once.
for (const call of [
  () => step(alloc(4) + 8, 4, 0),
  () => step(alloc(4), 4096, 0),
  () => {
    const at = alloc(4);
    step(at, 4, 0);
    return step(at, 4, 0);
  },
]) {
  const answer = call();
  const said = new DataView(memory.buffer).getUint32(answer, true);
  assert.match(
    new TextDecoder().decode(new Uint8Array(memory.buffer, answer + 4, said)),
    /not the room/,
  );
  done();
}
console.log("card_deck answered 3,000 taps as WebAssembly");
