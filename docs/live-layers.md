# Live layers

Things that move or change while the map is open: where you are, aircraft, ships and
satellites, weather, directions, and what plugins add.

> **Disclaimer.** mapterm shows other people's data as they publish it, and that data can be
> late, incomplete or wrong. mapterm is not for navigation, flight planning or emergencies:
> follow official sources and local authorities. While a live layer is on, a short version
> shows after the credits at the bottom of the map, and `?` shows it in full.

## Your location

`--at here` starts the map where you are, zoomed to how precise the fix is, and
**`g`** flies there (and marks it) at any time. mapterm gets the position from a
command that prints `LAT LON [ACCURACY_M]`:

- On macOS, [CoreLocationCLI](https://github.com/fulldecent/corelocationcli)
  (`brew install --cask corelocationcli`), found on `PATH`. It uses Location
  Services, so the first run asks for permission, and Wi-Fi must be on. (A plain
  command-line program can't ask for that permission itself.)
- Anything else with `--location-cmd CMD` or `MAPTERM_LOCATION_CMD`: gpsd
  (`gpspipe -w -n 5 | jq -r 'select(.class=="TPV") | "\(.lat) \(.lon)"' | head -1`),
  your phone, or a fixed spot (`echo 38.8895 -77.0353`).

The command runs only for `--at here` and `g`; nothing is sent anywhere.

## Live aircraft

`--adsb` draws live aircraft over the map from a free ADS-B feed that needs no key:
[adsb.lol](https://api.adsb.lol) (the default, ODbL) or `--adsb fi`
([adsb.fi](https://github.com/adsbfi/opendata)), or your own readsb-format endpoint
as a URL with `{lat}`, `{lon}` and `{nm}`. adsb.lol's data is
[ODbL](https://opendatacommons.org/licenses/odbl/summary/), credited first on the
status line.

mapterm goes easy on these free services:

- **adsb.lol's quota:** without a key it allows 500 requests a day per address, so
  mapterm asks every 30 s (about 4 hours of watching). A free
  [feeder key](https://www.adsb.lol/docs/feeders-only/re-api/) (7,200 a day), from
  `ADSB_LOL_KEY` or `--adsb-key-cmd`, makes it every 12 s; the key is only sent to
  adsb.lol. The status line shows the requests left, and as they run low mapterm
  spreads the rest over the time until the quota resets instead of running out.
- At most a 60 nm circle (`--adsb-radius`), a bit more than the view; panning away
  asks sooner, but no more than three times as often.
- Nothing below zoom 7 (the status line says to zoom in).
- After an error, 30 s doubling to 5 minutes; after "too many requests", as long as
  the feed's `Retry-After` says.

- The map switches to `mapterm-aviation`, a dark, quiet style for this: dim land
  and water, only motorways and larger places, and airports standing out (codes
  from zoom 7, runways from zoom 10, taxiways and aprons closer in). `M` cycles to
  the others; `--raster esri-dark` or `--raster esri` with `v` twice (roads and
  labels off) puts the planes over imagery alone.
- Each aircraft is an arrow along its track, colored by altitude (gray on the
  ground, green low, through yellow and orange, to pink at cruise), with its
  callsign. A trail shows the last 90 s, fading: drawn as an image under the text
  in terminals with kitty graphics (braille lines would shimmer as they grow).
- **Click** an aircraft (or **Tab** / **shift+Tab** through them from the middle of
  the map out) for a live panel: callsign, type, registration, altitude and climb
  rate, speed, track, squawk, distance from you with `--at here`. **`f`** follows
  it; **Esc** closes.
- Aircraft move smoothly: mapterm keeps every fix with the time it was true and
  draws the aircraft a poll interval in the past, interpolating between real fixes (Cesium's
  sampled positions), so planes glide through turns instead of overshooting and
  jumping back. Past the last fix they continue along their track for up to 30 s.

The library side is `mapterm::timeseries` (`SampledPosition`: samples in, position
at any time out, with trails) and `mapterm::adsb` (`Feed`, `Tracks`), for any
moving data in your own app: update a GeoJSON source with `set_data` a few times a
second.

## Live ships

`--ais` draws live ships from [aisstream.io](https://aisstream.io)'s free AIS
stream. It needs a free key (sign in with GitHub, then create one under API keys),
from `AISSTREAM_API_KEY` or a command (`--ais-key-cmd 'pass show aisstream/api-key'`).

- Ships stream in over a WebSocket for a box around the view, from zoom 7; there's
  no polling and no quota. Panning away reconnects with a new box (at most every
  3 s); after a dropped connection mapterm waits 5 s, doubling to 5 minutes, and
  three drops right after subscribing (aisstream.io's answer to a bad key) stop it.
- Each ship is an arrow along its course (a dot when still), colored by kind:
  cargo, tanker, passenger, fishing, pleasure, tug and service, high speed,
  military, other. Names show beside them; trails cover the last 10 minutes.
- Positions arrive every few seconds under way and every few minutes at anchor;
  ships are drawn 10 s in the past and glide between fixes like aircraft.
- **Click** a ship (or **Tab** through them when there are no aircraft) for its
  status (under way, at anchor, moored), speed, course, destination, ETA, size,
  draught, call sign, IMO and MMSI. Names and voyage details come in their own
  messages every few minutes, so a ship can show only its MMSI at first.
- With `--adsb` too, ships draw under the aircraft; a click picks an aircraft
  before a ship.

aisstream.io is free and in beta; it can take several seconds (sometimes tens of
seconds) to accept a connection.

## Weather balloons

`--sondes` draws the radiosondes that weather services launch twice a day, as tracked by
amateur radio receivers feeding [SondeHub](https://sondehub.org). No key is needed; the
data is [CC BY-SA 2.0](https://creativecommons.org/licenses/by-sa/2.0/), credited on the
status line.

- Each balloon is ▲ while climbing and ▼ after it bursts (around 30 km up), colored by
  altitude, with its serial; its trail is the flight so far.
- **Click** one (or **Tab** through them when there are no aircraft or ships) for its
  altitude, climb or fall rate, drift, temperature, humidity, battery, the frequency it
  transmits on (to hear it yourself), the station that heard it, and SondeHub's landing
  prediction: the predicted path and a ✕ where it should land, with the time.
- The receiving stations that hear them show as ⌂, green while hearing a balloon, and a
  selected balloon has lines to the stations hearing it now, listed in its panel by
  signal; click one there to fly to it. Operators report where their radio is, often their
  home, so mapterm shows, measures from and keeps each station only as an area (the middle
  of a ~5 km grid cell, drawn from zoom 9), like a phone's approximate location. Stations
  are kept on disk for 30 days, so they show before any balloon is heard.
- Launch sites show as ⊙ (NOAA's upper-air stations still launching, about 800 worldwide,
  from its [IGRA](https://www.ncei.noaa.gov/products/weather-balloon/integrated-global-radiosonde-archive)
  station list, public domain, kept 30 days). Click one for its WMO number, how long it's
  launched, its usual launch times (00 and 12 UTC, in your time) and the next one, and the
  balloons followed that went up from it; a balloon first heard low near a site says it
  was launched from there.
- SondeHub asks clients not to poll its API, so mapterm asks it once for the balloons
  around the view (again only when the view moves far away, at most once a minute) and
  then follows each one's live MQTT topic over a WebSocket, plus the slow feed of newly
  heard balloons, kept when they're near. It never takes the global feed.

mapterm is for the balloons around where you're looking. For the whole picture (every
balloon worldwide, recovered sondes, chase cars) use the
[SondeHub Tracker](https://sondehub.org); amateur balloons (APRS, Horus, WSPR and others)
are on the [SondeHub Amateur tracker](https://amateur.sondehub.org). If you head out to
recover one, read SondeHub's
[Radiosonde Hunting Etiquette](https://github.com/projecthorus/sondehub-tracker/wiki/Radiosonde-Hunting-Etiquette)
first.

## Street-level photos

`--streetview` shows street-level photos from [Mapillary](https://www.mapillary.com)
([CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/)), taken by its
contributors with phones, dashcams and 360° cameras. Click the map where nothing else is
and the panel shows the nearest photo within 50 m: the photo itself where the terminal
shows images (kitty graphics), when it was taken and which way it looks, who took it, and
its page on Mapillary; **tab** steps through the others nearby, and the map marks where
it was taken (an arrow the way it looks, ◎ for a 360° panorama).

It needs your own Mapillary client token: sign up, register an application at
mapillary.com/dashboard/developers (read access is enough), and pass
`--mapillary-key-cmd 'pass mapillary/token'` or set `MAPILLARY_TOKEN`.

Green dots (zoomed out) and lines show where there are photos. It's
"street view" in `L`: start it there while running (the token still comes from
`--mapillary-key-cmd` or `MAPILLARY_TOKEN`), and turn it off and on; while it's off,
clicks don't look for photos. Photos are kept in
`~/.cache/mapterm/mapillary` for a week; Mapillary's links to them expire and aren't kept.

## Satellites

`--sats` shows satellites, placed from [CelesTrak](https://celestrak.org)'s orbital
elements with SGP4. No key is needed, and once the elements are in nothing more goes over
the network: positions are worked out locally, several times a second, so satellites move
smoothly (mapterm's ISS agrees with live trackers to within a kilometer).

- Groups are CelesTrak's, comma-separated: `--sats` alone is `active`, every active
  satellite CelesTrak publishes (~17,000: the ISS, Earth-imaging ones such as WorldView and
  Legion, and Starlink's ~11,000, of which a couple of hundred are always above the
  horizon). Smaller groups: `visual` (the ~150 brightest), `stations`, `starlink`,
  `resource`, `amateur`, `weather`, `gnss` and more. Dead satellites and debris aren't
  included.
- **`p`** opens a finder over everything live (satellites, aircraft, ships), fzf-style:
  type any part of a name, NORAD number, callsign or MMSI, or an operator (`digitalglobe`,
  `planet`, `spacex`), ↑/↓ to choose, Enter to select it and fly there.
- **By country:** the panel shows each satellite's owner and launch date, from CelesTrak's
  satellite catalog (refreshed daily). Type a country in the finder (`china`, `japan`,
  `russia`, `india`, or a catalog code such as `PRC`, `CIS`, `ESA`) and choose it to show
  only its satellites; "All countries" shows them all again. `--sats-country PRC,JPN`
  starts that way.
- **`o`** cycles how satellites are colored: by orbit class, by owner (the six with the
  most satellites get a color each, Starlink on its own apart from the rest of the USA,
  everyone else "other"), or by mission (`--sats-color orbit|country|mission` starts with
  one).
- **Missions:** communications, Earth observation, radar imaging (SAR), weather,
  navigation, science, technology, amateur and education, military, space station (the
  ISS's and Tiangong's modules), crew and cargo craft (Soyuz, Progress, Dragon, Cygnus,
  Shenzhou, Tianzhou, by name). CelesTrak's station group also holds the small satellites
  deployed from the ISS; those count as amateur and education.
  CelesTrak groups satellites by purpose (weather, resource, gnss, science, military...),
  so mapterm reads those groups' catalogs (kept a day; a satellite in several takes the most
  specific), and knows radar imaging by name (Umbra, ICEYE, Capella, Sentinel-1, RADARSAT,
  TerraSAR-X, COSMO-SkyMed, SAOCOM, NISAR, ALOS, Gaofen-3, StriX, QPS-SAR and more, each
  name checked against CelesTrak's) and the big communications constellations by name.
  Well-known constellations no group covers (Hulianwang, Yaogan, IRIDE, Jilin, Satellogic,
  Spire...) are named by their constellation when no group claims them, and every
  geosynchronous satellite left is counted as communications. What's still "other" is
  mostly objects not yet identified (named only by launch) and rideshare objects.
- **Radio:** the panel lists what the satellite transmits on, from the
  [SatNOGS DB](https://db.satnogs.org) (Libre Space Foundation's community database, CC
  BY-SA 4.0): each active transmitter's downlink frequency in MHz, its mode (FM, APRS,
  SSTV, BPSK, LoRa...) and what it is, the uplink for transceivers and transponders, and
  ⚠ where SatNOGS flags one as off its coordinated frequency; then how many more and how
  many inactive. With the next pass over you, that's when to listen and what to tune to.
  The finder filters to satellites with an active downlink (`radio`), one mode (`fm`,
  `lora`, `sstv`, `cw`...), or an active uplink too (`uplink`, `repeater`): the ones you
  can transmit through, with a licence; or `voice` (FM, SSB or AM that's a repeater,
  transponder or labelled voice) or `data` (digital modes, and FM packet or telemetry).
  They combine, and the radio ones must hold for the same transmitter: `amateur`, then
  `uplink`, then `voice` leaves the voice repeaters and transponders you can work (SO-50,
  AO-27, AO-123, the TEVEL2s, the ISS...); `data` instead of `voice`, the APRS digipeaters
  and other packet satellites. The labels come from each transmitter's mode and
  description, so they're a good guide, not a guarantee. The whole list is one request (about 4 MB) kept a day; after an
  error mapterm uses the old copy and doesn't ask again for 2 hours, and without one the
  panel just has no radio section. If your network can't reach db.satnogs.org,
  [`--proxy`](network.md) can.
- **Filter by mission or operator** from the finder too: `sar`, `weather`, `navigation`,
  `imaging` (Earth observation and SAR together), or an operator: `planet`, `vantor`,
  `iceye`, `umbra`, `spire`, `airbus`... Filters combine (Chinese imaging satellites:
  choose China, then imaging); "Show all satellites" clears them.

## Plugins

```
mapterm --plugin quakes --at 20,-150 -z 2   # earthquakes, the past day
mapterm --plugin quakes:week                # another of its layers
mapterm --plugin closures --at 39.2,-76.8 -z 8  # road closures and work zones, MD, VA, DE, NJ
mapterm --plugin census:income --at 38.9,-77 -z 9 # areas shaded by a measure; C for the next
mapterm --plugin fires --at 40,-112 -z 4    # US wildfires and their perimeters
mapterm --plugin tfrs --at 38.9,-77.03 -z 8 # FAA flight restrictions
mapterm --plugin alerts --at 39,-90 -z 4    # US weather alerts
mapterm --plugin outages --at 39.6,-76.6 -z 7   # power outages, Pennsylvania and Maryland
mapterm --plugin floods --at 38.8,-77.3 -z 9    # river and creek levels
mapterm --plugin towers --at 38.9,-77.03 -z 10  # antenna structures registered with the FCC
mapterm --plugin nasa-balloons --at -80,100 -z 2 # NASA's scientific balloons (nasa-balloons:all: past flights)
```

`--plugin NAME[:LAYER]` draws a layer from a data plugin: the program `mapterm-NAME` on your
PATH, or a path to one. Plugins live in their own repository, mapterm-plugins, with the
protocol to write one. They're listed in `L` (on and off) and `D` (how each is doing); those
installed but not running are in `L` too, and enter starts one. Listing them runs nothing.
The legend, status line and panels they bring show like any other layer's.

Some plugins read a key of yours from the environment: `CENSUS_API_KEY`, or
`VDOT_SMARTERROADS_TOKEN` for Virginia's road closures. Set the variable, or keep the key in
your password manager and name a command that prints it; only a plugin that asks for that key
gets it:

```
mapterm --plugin census --plugin-key CENSUS_API_KEY 'pass census/key'
```

## The clock and timeline

mapterm has a clock, after Cesium's: live, it's real time. Plugins with pictures of the map at
different times (weather radar, weather satellites, image history) and with things in force
from a time to a time (weather alerts) follow it; aircraft, ships and satellites stay live
whatever it says.

```
mapterm --plugin radar --at here -z 6           # rain and snow, the last two hours
mapterm --plugin radar --plugin alerts          # with the alerts in force then
mapterm --plugin sky                            # the weather satellite over the view
mapterm --plugin scenes --at 38.9,-77 -z 11     # each satellite image of this spot, last year
```

| Key | Does |
| --- | --- |
| `space` | play the pictures in a loop, each fading into the next; again to pause |
| `<` `>` | play backward or forward |
| `[` `]` | slower or faster |
| `,` `.` | step back or forward one picture; `.` past the latest goes back to now |
| `R` | hide or show the pictures |

A **timeline** sits under the map: tick labels over a bar, the pictures' times marked or
shaded, real time marked ╂ and the clock's time as the needle ●. Click or drag on it to go to
that time (at or past now goes back to live); the wheel zooms it about the pointer, shift+wheel
(or a sideways swipe) pans it. A weather alert picked has its period shaded. Times are in this
computer's time zone (`--utc` for UTC).

With radar or alerts the map switches to `mapterm-weather` (unless you give `--style`, a source
or `--light`; `M` cycles styles): greys only, so theirs is the only color on it. Where the
terminal shows images, pictures go under the roads and labels; elsewhere they're cell colors.
Until a picture's tiles are in, the one before stays up, so it never flashes blank.

## Directions

```
mapterm --route 'Alexandria, VA' 'Annapolis, MD'
mapterm --route here 38.98,-76.49 --plugin closures # from where you are, around closed roads
mapterm --route here 'Great Falls Park' --route-mode bike
```

Each end is `here` (your location), `LAT,LON`, or a place to search for, as `/` does. Or
search with `/` and press `d`: directions there from your location (after `g` or `--at
here`), else from the map's center. The route is a bright cyan line (an image where the
terminal shows images), the map fits it, the status line has its distance and time (⮕ 42
mi · 46 min), and a panel lists the turns; `Esc` hides the panel, `x` clears the route.
Valhalla gives up to three routes: the fastest is picked, the others are drawn dim, and the
panel lists each with its time, distance and main road; `1`–`3` picks one.
`--route-mode` is `car` (the default), `bike` or `walk`.

With `--plugin closures`, routes avoid the closed roads near the trip: once the closures are in,
the route is asked for again leaving those roads out, and the panel says how many points it
avoided. Times are estimates, without traffic.

Routes come from Valhalla, the open routing engine over OpenStreetMap: by default the
public server FOSSGIS runs, which is fair-use like OpenStreetMap's other demo services, so
mapterm asks only when you ask for a route, at most once a second, and identifies itself
(`X-Client-Id: mapterm`). For heavier use, run your own Valhalla and give `--router URL`
(or `MAPTERM_ROUTER`). Not for navigation.

## Legends

Whatever is colored gets a legend in the map's lower left, with how many of each:
satellites by orbit or by country, aircraft by altitude, ships by kind. **`L`** hides or
shows them. Images under the text (satellite dots, trails, tracks) keep clear of the
legend boxes.
- Each satellite is ◇ (the ISS ◆), colored by its orbit's standard class, from its
  elements: **LEO** (apogee up to 2,000 km), **MEO** (up to geosynchronous), **GEO**
  (geostationary: one orbit a sidereal day, circular, over the equator), **GSO**
  (geosynchronous but inclined or eccentric), **HEO** (highly elliptical, eccentricity over
  0.25, such as Molniya), or beyond GEO. The panel shows the class and the orbit's perigee
  and apogee. Starlink
  satellites are a small · without names, since there are thousands; select one to see
  its name.
- Where the terminal shows kitty graphics, satellites are dots in an image placed to the
  pixel, redrawn five times a second, so they glide instead of hopping a cell at a time;
  their names are drawn with them in JetBrains Mono (bundled; `MAPTERM_FONT=/path/to/font`
  for another), and the text markers come back while you pan.
- **Click** one (or **Tab** through them when there are no aircraft or ships) for its
  altitude, speed, period and inclination, and its ground track for the next orbit on the
  map. With `--at here` the panel shows where it is in your sky when it's up, and its next
  pass over you that rises at least 10° (rise, highest point, set, in this computer's time zone; `--utc` for UTC).
- CelesTrak updates elements every 2 hours and asks for one download per update, blocking
  repeats. mapterm keeps each group in `~/.cache/mapterm/celestrak` (`mapterm --cache`
  shows it as `orbits`) and downloads only when that copy is over 2 hours old; after any
  error it uses the old copy and doesn't ask again for 2 hours. It asks for CSV and gzip,
  as CelesTrak prefers, and refuses `active` together with `starlink` (the first holds the
  second).
