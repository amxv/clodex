// One-time uploads in workerd (Miniflare): a file sent to /upload/<token>
// reaches clodex's waiting request, and the sender gets clodex's answer.

import { afterAll, beforeAll, expect, test } from "bun:test";
import { createHash, randomBytes } from "node:crypto";
import { request as httpRequest } from "node:http";
import { SECRET, UPLOAD, connectDevice, device, http, sleep, startRelay } from "./harness.mjs";

let relay;
let origin;
let link;

beforeAll(async () => {
  relay = await startRelay();
  origin = relay.origin;
  link = await connectDevice(relay);
}, 60_000);

afterAll(async () => {
  link?.socket.close();
  await relay?.mf.dispose();
});

const sha256 = data => createHash("sha256").update(data).digest("hex");
const json = value => ({ headers: { "content-type": "application/json" }, body: JSON.stringify(value) });

/** Register a link the way clodex does. */
async function newLink(size, ttl_ms = 60_000) {
  const token = randomBytes(32).toString("base64url");
  const id = sha256(token);
  const response = await device(origin, "/device/upload", json({ id, size, ttl_ms }));
  expect(response.status).toBe(204);
  return { id, url: `${origin}/upload/${token}` };
}

const put = (url, body, headers = {}) => http(url, { method: "PUT", body, headers });
const pickUp = id => fetch(`${origin}/device/upload/${id}`, { headers: { authorization: `Bearer ${SECRET}` }, keepalive: false });
const finish = (id, status, message) => device(origin, `/device/upload/${id}`, json({ status, message }));

/** Send `body` to a link and act as clodex: returns what arrived and what the sender was told. */
async function transfer(target, body, status = 200) {
  const before = link.frames.length;
  const sent = put(target.url, body);
  const frame = await link.nextCall(before, UPLOAD);
  expect(frame?.id).toBe(target.id);
  const arrived = Buffer.from(await (await pickUp(target.id)).arrayBuffer());
  expect((await finish(target.id, status, `status ${status}`)).status).toBe(204);
  return { arrived, answer: await sent };
}

test("a file arrives intact, the sender gets clodex's answer, and the link is used up", async () => {
  for (const size of [0, 1, 3_000, 5_000_000]) {
    const body = randomBytes(size);
    const target = await newLink(size);
    const { arrived, answer } = await transfer(target, body);
    expect(arrived.length).toBe(size);
    expect(sha256(arrived)).toBe(sha256(body));
    expect(answer.status).toBe(200);
    expect(await answer.text()).toBe("status 200\n");
    expect((await put(target.url, body)).status).toBe(404);
  }
}, 30_000);

test("a transfer that clodex refuses can be tried again on the same link", async () => {
  const target = await newLink(4);
  const refused = await transfer(target, "nope", 422);
  expect(refused.answer.status).toBe(422);
  const saved = await transfer(target, "good");
  expect(saved.arrived.toString()).toBe("good");
  expect(saved.answer.status).toBe(200);
}, 30_000);

test("clodex can refuse without taking the bytes, and 410 ends the link", async () => {
  const target = await newLink(4);
  const before = link.frames.length;
  const sent = put(target.url, "data");
  await link.nextCall(before, UPLOAD);
  await finish(target.id, 410, "unknown link");
  expect((await sent).status).toBe(410);
  expect((await put(target.url, "data")).status).toBe(404);
}, 30_000);

test("unknown, malformed and expired links and wrong sizes never reach clodex", async () => {
  const before = link.frames.length;
  expect((await put(`${origin}/upload/${randomBytes(32).toString("base64url")}`, "x")).status).toBe(404);
  expect((await put(`${origin}/upload/short`, "x")).status).toBe(404);
  const expired = await newLink(1, 1);
  await sleep(20);
  expect((await put(expired.url, "x")).status).toBe(404);
  const target = await newLink(4);
  const wrong = await put(target.url, "12345");
  expect(wrong.status).toBe(400);
  expect(await wrong.text()).toContain("exactly 4 bytes");
  expect((await http(target.url)).status).toBe(405);
  expect(link.frames.length).toBe(before);
  // None of that used the link up.
  expect((await transfer(target, "1234")).answer.status).toBe(200);
}, 30_000);

test("only clodex can register, collect or answer an upload", async () => {
  const target = await newLink(4);
  const bad = { headers: { authorization: "Bearer wrong", "content-type": "application/json" } };
  expect((await http(`${origin}/device/upload`, { method: "POST", ...bad, body: "{}" })).status).toBe(401);
  expect((await http(`${origin}/device/upload/${target.id}`, bad)).status).toBe(401);
  expect((await http(`${origin}/device/upload/${target.id}`, { method: "POST", ...bad, body: "{}" })).status).toBe(401);
  // Nothing to collect until a file is being sent, and nonsense is refused.
  expect((await pickUp(target.id)).status).toBe(404);
  expect((await device(origin, "/device/upload", json({ id: "x", size: 1, ttl_ms: 1 }))).status).toBe(400);
  expect((await finish(target.id, "200", "x")).status).toBe(400);
});

test("a second upload to a link in use is turned away", async () => {
  const target = await newLink(4);
  const before = link.frames.length;
  const first = put(target.url, "1234");
  await link.nextCall(before, UPLOAD);
  expect((await put(target.url, "1234")).status).toBe(409);
  expect(await (await pickUp(target.id)).text()).toBe("1234");
  await finish(target.id, 200, "saved");
  expect((await first).status).toBe(200);
}, 30_000);

test("a sender that disconnects half way breaks clodex's request, and the link works again", async () => {
  const size = 2_000_000;
  const target = await newLink(size);
  const before = link.frames.length;
  const { hostname, port, pathname } = new URL(target.url);
  const sender = httpRequest({ hostname, port, path: pathname, method: "PUT", headers: { "content-length": size } });
  sender.on("error", () => {});
  sender.write(randomBytes(100_000));
  await link.nextCall(before, UPLOAD);
  const response = await pickUp(target.id);
  setTimeout(() => sender.destroy(), 300);
  let arrived = 0;
  try {
    for await (const chunk of response.body) arrived += chunk.length;
  } catch {}
  expect(arrived).toBeLessThan(size);
  await finish(target.id, 422, "cut off");
  await sleep(100);
  expect((await transfer(target, randomBytes(size))).answer.status).toBe(200);
}, 30_000);

test("without clodex the sender is told so, and the link survives", async () => {
  const target = await newLink(4);
  link.socket.close();
  await sleep(300);
  const off = await put(target.url, "1234");
  expect(off.status).toBe(503);
  expect(await off.text()).toContain("clodex is off");
  link = await connectDevice(relay);
  expect((await transfer(target, "1234")).answer.status).toBe(200);
}, 30_000);
