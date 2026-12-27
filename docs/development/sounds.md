# Sounds

A network can place its own recordings or the Java client's built-in sounds
in its worlds. The server decides for each viewer what starts and stops.
The client mixes and fades.

## Author

Both schemas are built in. `Kraken::register_builtins` installs them, and so
does [`Kraken::register_sounds`](../../crates/atoll-kraken/src/builtin/sound.rs)
alone. A network that saved `atoll.sound` version 1 itself keeps it as long as
its rules equal the built-in ones. Labels and other editor metadata may differ.

- `atoll.sound` is one sound event with weighted variants. A variant plays an
  OGG Vorbis file with one or two channels, or another event.
- `atoll.sound_emitter` version 2 places a released sound by permanent ID or
  a vanilla event by name. Existing version 1 entries keep their schedules
  and can upgrade with the same payload.

This emitter plays waves along a pier and starts again when the recording ends.

```json
{
  "sound": "cnt_00000000000000000000000001",
  "place": {"kind": "template", "template": "tpl_00000000000000000000000001"},
  "world": "minecraft:overworld",
  "channel": "ambient",
  "area": {"kind": "region", "min": [0, 60, 0], "max": [48, 90, 16]}
}
```

For distant thunder, use a built-in event. Here each viewer waits 70 to
140 seconds for the first rumble and another 70 to 140 seconds for each
one after that.

```json
{
  "sound": {"event": "minecraft:entity.lightning_bolt.thunder", "duration_ticks": 160},
  "place": {"kind": "template", "template": "tpl_00000000000000000000000001"},
  "channel": "weather",
  "area": {"kind": "everywhere"},
  "interval_ticks": 1400,
  "max_interval_ticks": 2800,
  "delay_first": true
}
```

Choose a `minecraft:` event known to the supported Java version. Its recording
stays on the client. Set `duration_ticks` to an estimate of the longest variant
at your chosen pitch, from 1 to 12,000 ticks. The server uses this estimate
to tell when a sound has ended and whether to stop it on exit.

| Area | Heard by | Sound comes from |
|---|---|---|
| `point` | Viewers within `radius`, 1 to 256 blocks | The position |
| `region` | Viewers inside the box, up to 1,024 blocks wide | The viewer |
| `biome` | Viewers who stand in the biome | The viewer |
| `everywhere` | Every viewer in the place | The viewer |

Use mono recordings for points. The client does not fade a stereo recording
with distance, and the pack build warns about it.

`interval_ticks` sets the time between starts and defaults to the sound's
length, with a minimum of 10 ticks. To vary the delay, set both
`interval_ticks` and `max_interval_ticks`. Each interval is drawn separately
for each viewer, including both endpoints. Set `delay_first` to `true` to
wait one interval on entry. `chance` applies to each start. With `repeat`
set to `false`, the sound gets one chance to play per visit. On the `music`
slider a viewer hears one emitter at a time, the one with the highest `priority`.

## Place

Coordinates mean nothing without a world, so every emitter names exactly one
place:

- `map` covers the match worlds created from that map, on any server. The value
  is the permanent map ID (`map_…`), so sounds stay in place when the map gets a
  new revision. A match created by hand from a map name uses that name. An arena
  without a map uses `empty`. An arena template that pins a raw map digest has no
  map ID. Its sounds use the digest and must be placed again for a new one.
  The server logs one warning when it does not know the ID of its map.
- `template` covers the own worlds of every server that runs that template, in
  every group. Matches on those servers do not belong to it. The template is the
  same in staging and production, so promoted sounds play in both.

`world` limits an emitter to one dimension of its place. Without it, every
dimension counts. `everywhere` means everywhere in the place, never the whole
network.

The node tells a managed server its template and map ID. A server that does not
know its template logs a warning and plays no emitters placed on a template.

## Limits

The pack check and the pack build refuse a release that exceeds the first two.
The finding names the count and the limit, and for a crowded chunk also the
place and the chunk.

| Limit | Value |
|---|---|
| Emitters in reach of one chunk, including the `everywhere` emitters and the fullest biome of the same place | 32 |
| Chunks covered by all points and regions of a release, counted once per emitter | 131,072 |
| Scheduled starts for one viewer in one tick | 16, the rest follow in the next ticks |
| Time between two starts of one emitter | 10 ticks to one day |

A viewer who stays in one place gets at most 32 scheduled starts in ten
ticks. Leaving areas adds at most one stop per event and slider. An editor
chooses the area and an event from the release or the vanilla registry.
The server checks only emitters near the viewer. Sounds that game code
starts for chosen viewers do not count towards the starts per tick.

A recording may last ten minutes and take 32 MiB. The build measures each
recording once and refuses files with damaged pages or a length that is too short
for the audio they contain.

## Playback

A viewer gets sound packets only once the proxy reports the base pack of the
server's own release as applied. This rule also covers vanilla emitters,
so the whole schedule changes with the release.

A respawn or a change of worlds stops all sounds of that viewer. Emitters start
again a few ticks later.

A pack built before lengths were measured has no placed sounds. The server logs
a warning, starts and installs no sounds. Build the pack again to enable them.

The client has limits that the server cannot change:

- It stops sounds by event and slider only. If two emitters play the same event
  on the same slider, leaving one does not silence it while the other still
  plays. Its current instance runs to the end. Use different sliders or sounds
  where this matters.
- It cannot change the volume of a running sound, so an area ends abruptly.
- It cannot start a recording in the middle. A viewer who enters late hears it
  from the beginning.
