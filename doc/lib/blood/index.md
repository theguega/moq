---
title: Blood
description: Blocking calls, linear handles, and structured cancellation for Blood over the Rust core
---

# Blood

`moq` for [Blood](https://github.com/anomalyco/blood): ordinary blocking calls that a task scope can cancel, handles the compiler makes you release, and errors as a plain enum. It covers all of `moq-ffi`, as [Python](/lib/py/) and [C++](/lib/cpp/) do.

> **Early:** Blood is pre-alpha and breaks source between versions, so use exactly Blood 0.0.30. CI tests the package on Linux x86_64 and arm64, macOS arm64, and Windows x64, where Blood itself is experimental.

## Install

No release is published yet, so build the package from a checkout for now. Either way, pin the compiler in your `workspace.blood` and depend on `moq` with `allow_ffi`, since it links native code:

```blood ignore
// workspace.blood
Workspace { members: ["app", "moq-blood-VERSION"], toolchain: "0.0.30" }
```

```blood ignore
// app/package.blood
Package {
    name: "app"
    entry: "app.main"
    deps: [Dep { name: "moq", allow_ffi: true }]
}
```

- **From a release**: each one will be a [`blood-v*` GitHub release](https://github.com/moq-dev/moq/releases?q=blood-v) with a `moq-blood-VERSION.tar.gz`. Unpack it beside your own packages and list it as a workspace member, as above. Blood can't fetch it for you: it has no source for a release archive, and a `.Git` source misses the bindings, which aren't committed. The archive holds no native code. Blood downloads the static `moq-ffi` for your target on the first build and checks it against the SHA-256 in the package, so you need no Rust toolchain.
- **From a checkout**: run `just blood check` in [the repository](https://github.com/moq-dev/moq), which needs `blood` on your `PATH` and builds `moq-ffi`, renders the bindings into `blood/moq/gen/`, and stages a debug build of the library in `blood/moq/lib/`. Then copy `blood/moq` into your workspace and list that directory instead.

## Quick start

One program that serves a broadcast and reads it back:

```blood program
/// `app serve`, or `app watch URL FINGERPRINT` with what `serve` printed.
pub fn main() needs { std.sys.Env, std.sys.Stdio } fails { moq.Error, std.sys.IoError } {
    let args = std.os.args()
    provide { moq.Native } {
        if args.len() == 3 && args[0] == "watch" { watch(args[1], args[2])? } else { serve()? }
    }
}

/// Serve one broadcast to the first viewer, until it leaves.
fn serve() needs { moq.Native, std.sys.Stdio } fails { moq.Error, std.sys.IoError } {
    let origin = moq.OriginProducer.new(moq.OriginConfig {})
    defer moq.OriginProducer.release(move origin)
    // Hidden until announced, so nobody finds it half filled.
    let route = origin.route("greeting", moq.RouteOptions { hidden: true })?
    defer moq.Route.release(move route)
    let broadcast = route.broadcast()
    defer moq.BroadcastProducer.release(move broadcast)
    let track = broadcast.publish_track("text", .Some(moq.TrackInfo { max_age: .None, timescale: .Some(1_000) }))?
    defer moq.TrackProducer.release(move track)
    let group = track.append_group(text_frame("hello", 0))?
    defer moq.GroupProducer.release(move group)
    group.write_frame(text_frame("world", 20))?
    group.finish()?
    track.finish()?
    route.announce()?

    let config = moq.server_defaults(.Generate(["localhost"])).with_origins(.Separate { publish: .Some(origin.share()) })
    config.bind = .Some("127.0.0.1:0")
    let server = moq.Server.listen(move config)?
    defer moq.Server.release(move server)
    std.sys.Stdio.write_out("https://${server.local_addr()} ${server.cert_fingerprints()[0]}\n")?

    let .Some(request) = server.accept()? else { return }
    defer moq.Request.release(move request)
    let session = request.accept(moq.default_origins())?
    defer moq.Session.release(move session)
    try { session.closed()? } catch { e => std.sys.Stdio.write_out("viewer left: ${e.message()}\n")? }
}

fn text_frame(text: str, ms: u64) -> moq.Frame {
    moq.Frame { payload: std.bytes.of_str(text), timestamp: moq.Timestamp { value: ms, scale: .Some(1_000) } }
}

/// Print every frame, until the track ends.
fn watch(url: str, fingerprint: str) needs { moq.Native, std.sys.Stdio } fails { moq.Error, std.sys.IoError } {
    let config = moq.client_defaults()
    config.tls.trust = .Fingerprints([fingerprint.clone()])
    let client = moq.Client.new(move config)?
    defer moq.Client.release(move client)
    let session = client.connect(url)?
    defer moq.Session.release(move session)

    let origin = session.consume()
    defer moq.OriginConsumer.release(move origin)
    let broadcast = origin.request("greeting")?
    defer moq.BroadcastConsumer.release(move broadcast)
    let track = broadcast.subscribe_track_ordered("text", .None)?
    defer moq.OrderedTrackConsumer.release(move track)
    while track.next_group()? is .Some(group) {
        defer moq.GroupConsumer.release(move group)
        while group.read_frame()? is .Some(frame) {
            std.sys.Stdio.write_out("${frame.timestamp.value} ms: ${Vec.into_str_lossy(frame.payload)}\n")?
        }
    }
    session.shutdown()
    session.closed()?
}
```

Put it in `app/main.blood` under a `namespace app` line, then run `blood build app.main -o ./app-demo`, `./app-demo serve` in one terminal, and `./app-demo watch` with the printed URL and fingerprint in another:

```text
0 ms: hello
20 ms: world
```

`main` provides `moq.Native` once, around everything that uses the library. The samples below are functions to call inside it. They borrow a `moq.Session` or a broadcast from their caller and release only what they create.

## Connect

```blood
let config = moq.client_defaults()
config.implementation = .Some("my-app/1.0 ${moq.IMPLEMENTATION}")
config.tokens = ["eyJhbGciOi..."]
let client = moq.Client.new(move config)?
defer moq.Client.release(move client)
let session = client.connect("https://relay.example.com/demo")?
defer moq.Session.release(move session)
```

- **TLS**: `config.tls.trust` is `.System` by default. Set `.Fingerprints([...])` to pin a self-signed certificate or `.Roots { roots, system }` for your own CA, and `config.tls.identity` for mTLS. `.Insecure` is for local development only.
- **WebSocket**: `config.websocket` races a WebSocket against QUIC by default. Set `.Disabled`, or `.Enabled { delay: .Some(std.time.millis(200)) }` to adjust QUIC's head start.
- **Reconnects**: a connected session redials when its transport drops. Set `config.mode = .Once` to stop instead, and wait on `session.state_changed(revision)` to follow it.
- **Origins**: `session.publish()` and `session.consume()` are the session's own. To share one origin between sessions, pass it with `.with_origins(...)`.

## Publish

```blood program
/// Publish `path` with one `events` track, until the session ends.
fn publish(session: moq.Session, path: str) needs { moq.Native } fails { moq.Error } {
    let origin = session.publish()
    defer moq.OriginProducer.release(move origin)
    let route = origin.route(path, moq.RouteOptions { hidden: true })?
    defer moq.Route.release(move route)
    let broadcast = route.broadcast()
    defer moq.BroadcastProducer.release(move broadcast)

    // Untimed: each group has a key instead of a time.
    let events = broadcast.publish_track("events", .Some(moq.TrackInfo { max_age: .None }))?
    defer moq.TrackProducer.release(move events)
    let group = events.append_group(moq.Frame { payload: std.bytes.of_str("ready"), timestamp: moq.Timestamp { value: 0, scale: .None } })?
    defer moq.GroupProducer.release(move group)
    group.finish_at(1)?
    route.announce()?

    session.closed()?
}
```

A broadcast stays announced while anything publishing on it is held, so keep the route until late viewers have read what they need. To serve tracks only when someone asks, hold `broadcast.requests()`. To answer for every path under a prefix, use `origin.claim(prefix, ...)`.

## Subscribe

```blood program
/// Print each broadcast under `prefix` as it comes and goes.
fn list(session: moq.Session, prefix: str) needs { moq.Native, std.sys.Stdio } fails { moq.Error, std.sys.IoError } {
    let origin = session.consume()
    defer moq.OriginConsumer.release(move origin)
    let announced = origin.announced(moq.AnnounceConfig { prefix: prefix.clone() })?
    defer moq.AnnounceConsumer.release(move announced)
    while announced.next()? is .Some(event) {
        match move event {
            .Present { announce } => {
                defer moq.Announce.release(move announce)
                std.sys.Stdio.write_out("+ ${announce.prefix}\n")?
            }
            .Absent { announce } => {
                defer moq.Announce.release(move announce)
                std.sys.Stdio.write_out("- ${announce.prefix}\n")?
            }
            .Unknown => {}
        }
    }
}
```

`origin.request(path)` reads one broadcast that is already announced. `origin.follow(path)` also waits for it to appear, then yields each new run when its publisher restarts.

By default a raw track serves only its newest group, so a chat or event log silently loses most messages. To deliver them all, publish with `max_age: .None`, as above, and ask for every group:

```blood program
/// Print every message of `name`, oldest first.
fn read_all(broadcast: moq.BroadcastConsumer, name: str) needs { moq.Native, std.sys.Stdio } fails { moq.Error, std.sys.IoError } {
    let every = moq.subscription_defaults()
    every.ranges = .Some([moq.Range { start: .Some(moq.Timestamp { value: 0, scale: .None }) }])
    let track = broadcast.subscribe_track_ordered(name, .Some(every))?
    defer moq.OrderedTrackConsumer.release(move track)
    while track.next_group()? is .Some(group) {
        defer moq.GroupConsumer.release(move group)
        while group.read_frame()? is .Some(frame) {
            std.sys.Stdio.write_out("${Vec.into_str_lossy(frame.payload)}\n")?
        }
    }
}
```

Read groups with `next_group()`: the ordered track's `read_frame()` returns only a group's first frame, and `recv_group()` on a plain `subscribe_track` returns held groups newest first. Caches still drop idle groups (after 30 seconds by default), so this replays recent messages, not a full history.

## Encoded media

`moq.media` publishes frames your own encoder made, and fills the catalog from them:

```blood program
/// Publish 20 ms Opus packets as the `voice` rendition. `head` is the encoder's OpusHead.
fn publish_opus(broadcast: moq.BroadcastProducer, head: [u8], packets: [Vec<u8>]) needs { moq.Native } fails { moq.Error } {
    let init = moq.media.AudioInit { format: moq.media.AudioFormat.opus(), data: head.to_vec() }
    let audio = moq.media.TrackProducer.audio(broadcast, .Named(.Some("voice")), init)?
    defer moq.media.TrackProducer.release(move audio)
    let sample: u64 = 0
    for packet in packets {
        audio.write_frame(moq.Frame { payload: packet.clone(), timestamp: moq.Timestamp { value: sample, scale: .Some(48_000) } })?
        sample += 960
    }
    audio.finish(.Some(moq.Timestamp { value: sample, scale: .Some(48_000) }))?
}

/// Read each audio rendition of the first catalog to its end.
fn read_audio(broadcast: moq.BroadcastConsumer) needs { moq.Native, std.sys.Stdio } fails { moq.Error, std.sys.IoError } {
    // Zero applies each catalog on arrival. A player that holds updates until its media reaches
    // them passes its playout delay.
    let catalogs = moq.media.CatalogConsumer.subscribe(broadcast, std.time.millis(0))?
    defer moq.media.CatalogConsumer.release(move catalogs)
    let .Some(catalog) = catalogs.next()? else { return }
    for id in catalog.audio.keys_view() {
        let .Some(audio) = catalog.audio.lookup(id) else { continue }
        let track = moq.media.TrackConsumer.subscribe(broadcast, moq.media.TrackConfig { rendition: .Audio { id: id.clone(), config: audio } })?
        defer moq.media.TrackConsumer.release(move track)
        while track.next()? is .Some(read) {
            match read {
                .Frame { frame } => std.sys.Stdio.write_out("$id: ${frame.payload.len()} bytes\n")?,
                .Gap { .. } | .End { .. } => std.sys.Stdio.write_out("$id: break\n")?,
                .Unknown => {}
            }
        }
    }
}
```

`moq.media.TrackStreamProducer` takes an unframed video stream such as Annex B, and `moq.media.ContainerProducer` a container such as fMP4 or MPEG-TS.

## Raw audio and video

`moq.video` and `moq.audio` run the codec inside the library:

```blood program
/// Encode RGBA pictures at 30 fps as the `camera` rendition, once somebody watches.
fn publish_camera(broadcast: moq.BroadcastProducer, pictures: [Vec<u8>]) needs { moq.Native } fails { moq.Error } {
    let catalog = moq.media.CatalogProducer.new(broadcast)?
    defer moq.media.CatalogProducer.release(move catalog)
    let camera = moq.video.Producer.open(
        catalog,
        moq.video.ProducerOptions {
            input: moq.video.EncoderInput { format: moq.video.PixelFormat.rgba(), width: 640, height: 360, framerate: moq.video.FrameRate { numerator: 30, denominator: 1 } }
            output: moq.video.EncoderOutput { codec: moq.video.Codec.h264() }
            track: .Some("camera")
        },
    )?
    defer moq.video.Producer.release(move camera)
    // Unwatched pictures are dropped, so wait for a viewer before writing a finite clip.
    let demand = camera.demand()?
    defer moq.TrackDemand.release(move demand)
    demand.refresh()?
    let n: u64 = 0
    for picture in pictures {
        camera.write(moq.video.Frame { timestamp: moq.Timestamp { value: n, scale: .Some(30) }, data: picture.clone() })?
        n += 1
    }
    camera.finish(.Some(moq.Timestamp { value: n, scale: .Some(30) }))?
}

/// Decode one video rendition, which the catalog lists under `id`.
fn watch_camera(broadcast: moq.BroadcastConsumer, id: str, rendition: moq.media.Video) needs { moq.Native, std.sys.Stdio } fails { moq.Error, std.sys.IoError } {
    let camera = moq.video.Consumer.subscribe(broadcast, moq.video.TrackConfig { id: id.clone(), rendition: rendition.clone() })?
    defer moq.video.Consumer.release(move camera)
    while camera.next()? is .Some(read) {
        match move read {
            .Frame { frame } => {
                // Release each picture promptly: a hardware decoder has only so many.
                defer moq.video.DecodedFrame.release(move frame)
                let pixels = frame.pixels(moq.video.PixelFormat.rgba())?
                std.sys.Stdio.write_out("${frame.width()}x${frame.height()}, ${pixels.len()} bytes\n")?
            }
            .Gap { .. } | .End { .. } => std.sys.Stdio.write_out("break\n")?,
            .Unknown => {}
        }
    }
}
```

`moq.audio.Producer` and `moq.audio.Consumer` do the same for PCM. Write to one encoder from one task at a time: an overlapping `write` fails with `moq.Error.Busy`.

## JSON

JSON travels as text, so any encoder works. This one derives it:

```blood program
@derive(Copy, std.Json)
struct Status {
    live: bool
    viewers: u64
}

/// Publish one state. Each later `update` replaces it.
fn publish_status(broadcast: moq.BroadcastProducer, status: Status) needs { moq.Native } fails { moq.Error } {
    let info = moq.TrackInfo { max_age: .Some(std.time.millis(0)), timescale: .Some(1_000), compression: .Some(moq.Compression.deflate()) }
    let track = broadcast.publish_track("status", .Some(info))?
    defer moq.TrackProducer.release(move track)
    let snapshots = moq.json.SnapshotProducer.new(broadcast, track, moq.json.SnapshotConfig {})?
    defer moq.json.SnapshotProducer.release(move snapshots)
    snapshots.update(std.json.encode(status), moq.Timestamp { value: 0, scale: .Some(1_000) })?
    snapshots.finish()?
}

/// Print each state, skipping ones already replaced.
fn watch_status(broadcast: moq.BroadcastConsumer) needs { moq.Native, std.sys.Stdio } fails { moq.Error, std.json.Bad, std.sys.IoError } {
    let snapshots = moq.json.SnapshotConsumer.new(broadcast, "status")?
    defer moq.json.SnapshotConsumer.release(move snapshots)
    while snapshots.next()? is .Some(read) {
        let status = std.json.decode<Status>(read.value)?
        std.sys.Stdio.write_out("${status.viewers} viewers\n")?
    }
}
```

For a log where every record matters, pair `moq.json.StreamProducer` with `moq.json.StreamConsumer`. `moq.json.WindowProducer` keeps a sliding run of records.

## Serve

```blood program
/// Serve up to 64 sessions at once, until `server` is cancelled.
fn serve_all(server: moq.Server) needs { moq.Native, std.sys.Stdio, std.tasks.Tasks } {
    std.tasks.for_n_unordered(64, 64) { _ =>
        try {
            while server.accept()? is .Some(request) {
                defer moq.Request.release(move request)
                serve_one(request) catch { e => std.sys.Stdio.eprintln("session ended: ${e.message()}") }
            }
        } catch { e => if e != moq.Error.Cancelled { std.sys.Stdio.eprintln("accept: ${e.message()}") } }
    }
}

fn serve_one(request: moq.Request) needs { moq.Native } fails { moq.Error } {
    if request.path() != "/demo" { return request.reject_unauthorized()? }
    let session = request.accept(moq.default_origins())?
    defer moq.Session.release(move session)
    session.closed()?
}
```

`request.path()` and `request.query()` are what the client dialed, for your own admission check. Accepted sessions use the origins in the server's config unless `accept` names others. To pass one client's broadcasts to the rest, as a relay does, give the server `.Shared { origin }` with an origin made with `proxy: true`. Load a deployed certificate with `moq.server_defaults(.Files([moq.TlsKeyPair { cert: "cert.pem", key: "key.pem" }]))`.

## Handles and release

Every `moq.Session`, `moq.TrackProducer`, and so on is a linear handle. The compiler refuses code that leaves one unreleased on any path, so follow each creation with a `defer`:

```blood
let broadcast = moq.BroadcastProducer.new()?
defer moq.BroadcastProducer.release(move broadcast)
let track = broadcast.publish_track("events", .None)?
defer moq.TrackProducer.release(move track)
track.finish()?
```

- Releasing the last handle to an object drops it. `share()` makes another handle to the same object, and each is released once.
- **Finish before you release.** `finish()` is a clean end. A producer released without one leaves its readers with `moq.Error.Dropped`.
- A record or enum holding handles, such as `moq.ClientConfig` or `moq.AnnounceEvent`, must be consumed too: move it into a call, `match move` it, or call its own `release()`.
- `cancel()` ends an object for every handle and wakes whoever waits on it. You still release each handle.

## Cancellation and tasks

Calls that wait, such as `accept`, `next`, and `closed`, block their task. Cancelling the scope around one fails it with `moq.Error.Cancelled` and leaves its handle usable, so a timeout needs nothing special:

```blood program
/// The newest state, or `.None` if none arrives within `limit`.
fn status_within(snapshots: moq.json.SnapshotConsumer, limit: std.time.Duration) -> Option<moq.json.Value> needs { moq.Native, std.tasks.Tasks } fails { moq.Error } {
    with_timeout(limit) { snapshots.latest()? } catch {
        std.tasks.Timeout {} => .None,
        _ => ?,
    }
}
```

- Provide `std.tasks.PoolTasks` beside `moq.Native` in `main` before you use `fork`, `scope`, or `with_timeout`.
- A `fork` borrows handles from outside its scope, so several tasks can use one session. It can't take a handle over: create it inside the fork, or `share()` it there and release the share.
- `with_timeout` can't return a handle, since a timeout could lose it. Read what you need from the handle inside it.

## Errors

Every failing call fails with `moq.Error`. Match its variants, and keep `message()` for logs:

```blood program
/// Why a dial failed, for a person deciding what to do next.
fn explain(e: moq.Error) -> str needs { moq.Native } {
    if e.is_auth() { return "the relay refused this token" }
    match e {
        .Connect { reason } => "not reachable, try again: $reason",
        .Refused { reason } => "fix the URL or the configuration: $reason",
        .Protocol { details } if details.kind == .TooManyRequests => "the relay is full",
        _ => e.message()
    }
}
```

`e.retry()` says whether to ask the same source again, find another route, or give up. Exceeding a relay's [session limits](/bin/relay/config#session-and-peer) is the `.TooManyRequests` above. The library logs its own errors to stderr. Call `moq.log_level("info")` once for more, or set `RUST_LOG`.

## Blood specifics

- **Timestamps** are exact: `moq.Timestamp { value: 960, scale: .Some(48_000) }`, or `scale: .None` with a group key on an untimed track. `catalog.now()` on a `moq.media.CatalogProducer` is the broadcast clock.
- **Defaults**: start from `moq.client_defaults()`, `moq.server_defaults(tls)`, and `moq.subscription_defaults()`, then set fields.
- **Limits**: a negative duration counts as zero, and a single argument over 2 GiB ends the program.
- **Adaptive bitrate**: `session.viewers()` divides the receive estimate. Hold a `viewers.watch(max_bps)` per broadcast, read its `rate()`, and release it to stop watching.
- **Stats**: `session.stats()` reports `version`, `rtt`, `estimated_send_rate_bps`, `bytes_sent`, `bytes_received`, `bytes_lost`, `packets_sent`, `packets_received`, `packets_lost`, and `datagrams_unrouted` (`.None` when unavailable). Use `session.recv_bandwidth()` or `session.viewers()` for receive-rate estimates.
- **Shutdown**: returning from `main` is enough. `moq.shutdown()` stops the library's threads before you unload the code.

Everything else maps 1:1 to [What every binding can do](/lib/#what-every-binding-can-do) and [Layers](/lib/layers). `blood map --docs 'moq.*'` lists every declaration, and `blood show --docs moq.Client.connect` prints one in full.

## Versions

The package shares MoQ's minor version, and each release is built for one `moq-ffi` and one Blood version. Until Blood is stable, expect a new compiler to need a new release of this package. Source: [`blood/moq`](https://github.com/moq-dev/moq/tree/main/blood/moq).
