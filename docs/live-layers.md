# Live layers

Things that move or change while the map is open: where you are, aircraft, ships and
satellites, weather, outages, earthquakes, fires, river levels, flight restrictions and
road closures.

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

## Antenna structures

`--towers` draws the structures registered with the FCC's
[Antenna Structure Registration](https://www.fcc.gov/wireless/systems-utilities/antenna-structure-registration)
(US; public domain, no key): towers, masts, poles and antennas on buildings that are tall or
near airports, about 142,000 standing. Each is a Ψ (an antenna) with its height (from zoom 8, as there
are so many); `i` shows the structure type, owner, place and registration number. These are
the physical structures only: which carriers or radios are on them isn't in the database.
mapterm keeps the FCC's weekly file (~38 MB) for a week.

## Mobile cells

`--cells` draws mobile network cells from [OpenCelliD](https://opencellid.org)
([CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/)), the open database of
cells measured by volunteers' phones: each cell (a radio on a mast; a mast often carries
several) at its *estimated* position, ▴ colored by radio: 5G NR magenta, LTE blue, 3G
green, 2G grey. They show from zoom 11 (the US alone has about 720,000); `i` shows the
carrier (for the big US networks; others by their network code), the cell and area ids,
the estimated range and how many measurements it rests on.

OpenCelliD needs a free account and key, and its live API is too tight for a map, so
mapterm uses its files: `mapterm --cells-download` (the US; `world` for all 5.5 million
cells; or mobile country codes, `--cells-download 234,235`) fetches them with your key, from
`--opencellid-key-cmd 'pass opencellid/token'` or `OPENCELLID_KEY`, at most once in 12 hours
each (OpenCelliD allows two downloads a day), and keeps them in
`~/.cache/mapterm/opencellid` as GeoParquet sorted so nearby cells sit together: a view
reads only the chunks it covers. Run it again now and then for newer data. The key is yours: keep it to yourself.

## Image history

`--scenes` finds every satellite image of the view's center taken in the last year and
shows them one at a time, each with its date: Sentinel-2 (10 m, about every 5 days) and
Landsat 8/9 (30 m, every 8 days together) by default (`optical`), or `sentinel1` for
Sentinel-1 radar, which sees through clouds and at night, or `all`. They come from
[Microsoft Planetary Computer](https://planetarycomputer.microsoft.com)'s catalogue (free,
no key), which renders each image as map tiles, from zoom 8.

The timeline marks when each image was taken, bright when clear and dim when cloudy;
`,` and `.` step from one image to the next, space plays them, and it opens on the newest
clear image. Images more than 60% cloudy are left out (`--scenes-cloud 100` keeps them
all). The status line says which satellite took the one shown, when, and how cloudy it
was. Move the view more than 15 km and it searches again. It's "image history" in `L`.

Unlike `--raster sentinel2`, a mosaic that blends the newest clear images together, each
image here is one pass of one satellite on one day.

## Weather satellites

`--sky` shows the weather satellites' pictures of the Earth from NASA's
[GIBS](https://nasa-gibs.github.io/gibs-api-docs/) (public domain, no key):

| name | satellite | every | covers |
|---|---|---|---|
| `goes-east` | GOES-East GeoColor | 10 minutes, the last 3 hours | the Americas, the Atlantic |
| `goes-west` | GOES-West GeoColor | 10 minutes, the last 3 hours | the Pacific, western North America |
| `himawari` | Himawari visible | 10 minutes, the last 3 hours | Asia, Australia, the western Pacific |
| `viirs` | VIIRS (NOAA-20) true color | daily, the last 2 weeks | the world |

Without a name it takes the geostationary satellite over the view, else VIIRS. GeoColor is
true color by day and infrared clouds with city lights by night. GIBS publishes the
geostationary pictures 45 to 60 minutes after they're taken, so the newest is about an
hour old.

They follow the clock like the radar: the timeline marks when each picture was taken (a
magenta ┃), `,` and `.` step from one to the next, space plays them, `<` and `>` play
backward and forward, and `.` at the newest goes back to live. It's "weather satellites"
in `L`, to start while running and turn off and on.

## Census

`--census` (or "census" in `L`) answers a click on the map with the US Census Bureau's
picture of the place: the census tract there (a neighborhood of a few thousand people),
the town, county and state it's in, its land area, and its outline on the map. All
public domain, from the [Census Geocoder](https://geocoding.geo.census.gov) and
[TIGERweb](https://tigerweb.geo.census.gov), with no key.

With a Census Data API key (free: [sign up](https://api.census.gov/data/key_signup.html),
then `--census-key-cmd 'pass census/key'` or `CENSUS_API_KEY`), the panel adds a profile
from the American Community Survey 5-year estimates, the tract beside its county and
state: population and density, median age, household income and income per person, the
share in poverty, with a bachelor's degree or more, owner-occupied homes, median rent and
home value, working from home, the average commute, and born abroad. Small tracts' ACS
figures have wide margins of error; the county and state columns are there to compare.
Outlines are kept 90 days and profiles 30 in `~/.cache/mapterm/census`.

`--census-map [MEASURE]` shades the map instead: every county when zoomed out, and from
zoom 8 every census tract of the states in view, in seven classes (quantiles: about as
many areas in each) by `density` (the default), `income`, `age`, `rent`, `home-value`,
`poverty`, `degree`, `wfh` or `population`, with a legend; `C` steps through them. It
needs no key: it reads the Census Bureau's bulk files, the ACS 5-year tables (2020-2024),
each the whole country in one 18-27 MB download, and the 2024 cartographic boundary files
(counties 12 MB, a state's tracts 1-4 MB). Each is downloaded once and kept; of a table,
only its county and tract rows (about 2 MB). Clicking an area gives its profile, as with
`--census`.

From zoom 12, `density`, `income`, `poverty` and `population` go a level finer, to block
groups (a few hundred to a few thousand people each), from the ACS 2020-2024 block groups
joined to their 2024 shapes that [Source Cooperative](https://source.coop/cboettig/census/acs-2020-2024/blockgroup)
publishes as PMTiles (public domain): streamed a tile at a time and kept in mapterm's tile
cache, colored in the tracts' classes so the colors mean the same as you zoom in. The
other measures aren't in those tiles and stay at tracts.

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

## Weather radar

```
mapterm --radar --at here -z 6
```

Rain and snow worldwide from [RainViewer](https://www.rainviewer.com) (no key), drawn over
the map. With `--radar` or `--alerts` the map switches to `mapterm-weather` (unless you give
`--style`, a source or `--light`; `M` cycles styles): greys only, so the radar and alert
colors are the only color on it, with water a slightly different grey rather than blue
(light rain is blue), coastlines and state and country borders as lines that stay readable
over the radar, motorways faintly, and city names light enough to read over rain. The radar
itself: where the terminal shows images, the radar's own colors over the land and water,
under the roads and labels; elsewhere, cell colors where it rains. RainViewer keeps the
last two hours in 10-minute scans:

| Key | Does |
| --- | --- |
| `space` | play the two hours in a loop (about six seconds), each scan fading into the next; again to pause |
| `<` `>` | play backward or forward |
| `[` `]` | slower or faster (60× to 4800×; 1200× plays two hours in six seconds) |
| `,` `.` | step back or forward one scan; `.` past the latest goes back to now |
| `R` | hide or show the radar |

A **timeline** sits under the map (after Cesium's): tick labels over a bar, the radar's two
hours shaded, real time marked ╂ and the clock's time as the needle ●. Click or drag on it
to go to that time (at or past now goes back to live); the wheel zooms it about the
pointer, shift+wheel (or a sideways swipe) pans it. With `--alerts`, the selected alert's
period is shaded too.

The status line shows the scan's time in this computer's time zone (☂ 17:40 EST · 20 min ago; ▶ playing, ⏸ paused; `--utc` for UTC). It
looks for new scans every 5 minutes. RainViewer serves detail to zoom 7; closer in, the
radar is the zoom 7 image enlarged.

**Being a good client.** RainViewer's free API is for personal, educational and small
community projects, allows 100 requests a minute per address and asks clients to cache.
mapterm asks for the scan list every 5 minutes, uses 512-pixel tiles (a quarter of the
requests), loads only the scan on screen unless playing (then the rest, a few at a time),
keeps them in memory, and holds itself to 60 tile requests a minute. Its terms ask for the
credit "Weather data by RainViewer" with a link, which mapterm shows while the radar is on.

**How it works.** The map has a clock (`mapterm::clock`, after Cesium's): live, it's real
time; playing, it loops over the scans. The radar is a time layer
(`mapterm::timelayer::TimeRaster`): a transparent image layer per scan, the one for the
clock's time shown, the next loaded ahead, and the one before kept up until a new one's
tiles are in, so it never flashes blank. Playing, each scan fades into the next through two
blends made from both (kitty can't draw an image half transparent, so a blend is a new
image); the last doesn't fade into the first. Aircraft, ships and satellites stay live whatever
the clock says.

## Weather alerts (US)

```
mapterm --alerts --radar --at here -z 6
```

The National Weather Service's warnings, watches and advisories (api.weather.gov, public
domain, no key) as areas outlined and faintly filled by severity (where the terminal shows
images, image tiles drawn by mapterm with smooth outlines, moved like imagery; braille
elsewhere): purple extreme, red
severe, orange moderate, yellow minor. Click one for its text: what it is, until when, who
issued it, the area, the headline, description and what to do. The status line counts the
alerts in force (⚠ 431).

Thunderstorm, tornado and flood warnings come with their own outline and show at once. Most
alerts (small craft, gale, wind, winter weather...) name forecast or marine zones instead,
and the NWS gives a zone's outline one zone a request: mapterm asks for them one a second,
the most severe alerts' first, and keeps them for 90 days, so the first time there are a lot
of alerts the areas fill in over some minutes (⚠ 431 (areas 340/1459)), and after that
almost all come from the cache. The list itself is asked for every 5 minutes with its ETag,
so an unchanged list is a tiny reply.

Each alert is shown only while it's in force (from its onset to its end, like a Cesium
entity's availability): live, that's now; with `--radar` paused or playing, the radar's
time. The NWS lists only alerts still active, so ones that ended within the radar's two
hours don't come back.

## Power outages

```
mapterm --outages --at 39.6,-76.6 -z 7
```

Customers without power, from the states that publish them as a public feed (no key), from
the utilities' reports, updated every 15 minutes:

| State | From | Counties | From zoom 9 |
|---|---|---|---|
| Pennsylvania | PEMA and PennDOT | by share out | municipalities, by share out |
| Maryland | Maryland Department of Emergency Management | by share out | ZIP codes, by customers out |

Areas are shaded by the share of customers out: yellow under 1%, through orange and red, to
magenta at 30% or more. Maryland's ZIP codes don't come with how many customers each has, so
they're shaded by how many are out instead (1–9 up to 2,000 or more), with a legend of their
own. Counties with nobody out are a faint outline. As with alerts, image tiles where the
terminal shows images, braille elsewhere.

Click an area for its numbers: customers out and served (an estimate), the share, the
county's total for a municipality, and when the figures were gathered. The status line has
each state's total (⚡ PA 207,492 · MD 176,862 out), and the legends count the areas in each
band.

mapterm asks every 5 minutes, with each layer's ETag, so an unchanged answer is a tiny reply.
The outlines never change: each layer's are fetched once and kept for 30 days. There are no
outage areas or restoration times; the states' maps have neither. With `--outages` the map
switches to `mapterm-weather`, like `--radar` and `--alerts`.

A state with a public feed of its own can be added as a few lines in `src/outages.rs`
(`FEEDS`): its layers' URLs and which fields hold what.

## River and creek levels

```
mapterm --floods --at 38.8,-77.3 -z 9
```

Every stream gauge in view from NOAA's National Water Prediction Service (public, no key),
down to small creeks, from zoom 8. Each is a ◆ in its NWS flood category: green no
flooding, yellow action stage (near flooding), orange minor, red moderate, purple major,
and a grey dot when it's out of service. Where a forecast is worse than now, the gauge is
drawn in the forecast's color with ↑ by its name; gauges from action stage up are named.
The status line counts them (◆ 158 gauges · 8 flooding), and the legend by category.

Click a gauge for its stage and flow now, its category and forecast, the stages at which
it floods (action, minor, moderate, major) with where it is now, the stage over the last
three days and the forecast as a small chart, and its record crests. The gauges are asked
for around the view (the service can't give the whole country at once), again when the
view leaves that area and every 10 minutes; a gauge's details once, when it's selected.
With `--floods` the map switches to `mapterm-weather`. For flood safety, follow your local
NWS office.
## Road closures

```
mapterm --closures --at 39.2,-76.8 -z 8
mapterm --closures --at 39.68,-76.38 -z 13     # one county's closures, close in
```

Road closures and work zones from county, city and state feeds (public, no key):

| Source | What |
|---|---|
| Maryland's road closure system (MD iMAP / MDOT SHA) | closures counties and cities enter: construction, accidents, parades, special events, farmers markets, block parties; active, and planned ones a week ahead |
| Montgomery County DOT | its closures, in the same form |
| Prince William County, VA | its road closures and incidents |
| Fairfax County, VA | its emergency management office's road hazards and restrictions (the service has been failing its queries; mapterm tries it each time, and says once if it fails) |
| MDOT SHA, DelDOT, NJDOT / TRANSCOM | work zones in the national WZDx format |
| VDOT (Virginia), with your own token | its WZDx work zones and its road closures (VaTraffic: construction, incidents, events, with the 511 text), from SmarterRoads |

Each is a line along the road where the source gives one, else a point. Red is a road
closed, orange restricted access (emergency or local only), amber lanes closed, yellow
other work zones, and purple a closure planned in the next week. The status line counts
them (━ 504 closures · 18 planned), and the legend by impact. Where a WZDx feed says all
lanes are open (or doesn't say) but its description says a lane is closed, the description
wins.

Click one for the road and cross streets, how much is closed, why (construction, accident,
parade...), the direction, when, the county or city, the text given, and the source. Every
feed is asked every 5 minutes.

Virginia's work zones need your own SmarterRoads token: register (free) at
smarterroads.vdot.virginia.gov, subscribe to the "WorkZone Data eXchange (WZDx)" and "VDOT
Road Closures" datasets, and either one's Details page shows your token. Keep it in your password manager and give mapterm a
command that prints it (or set `VDOT_SMARTERROADS_TOKEN`):

```sh
mapterm --closures --vdot-key-cmd 'pass show vdot/smarterroads-token'
```

VDOT's agreement doesn't allow sharing a token, so each user registers; mapterm sends it
only to VDOT's feed and never prints it.

With `--closures` (and no other map asked for) the roads are rendered: Esri's Dark Gray
Canvas goes underneath as an image (quiet greys made for overlays; Esri's terms apply), and
the vector map starts on labels only, so road and place names from `mapterm-roads` sit on
Esri's roads (`v` cycles all, labels only, off). With `--raster` of your own, a `--style`,
a source or `--light`, that's your map instead; `mapterm-roads` alone draws every road and
name in greys and cool whites by class with county lines and no warm colors, the closures'.
For the vector roads as real lines with their widths, `MAPTERM_PIXELS=1` (experimental,
kitty-graphics terminals). DC, Arlington, Alexandria and Loudoun publish no live
closures; Virginia's statewide feed needs a key.

## Flight restrictions

```
mapterm --tfrs --at 38.9,-77.03 -z 8
mapterm --tfrs --adsb --at 38.9,-77.03 -z 9     # with the aircraft
```

The FAA's flight restrictions (public, no key). Temporary flight restrictions (TFRs) from
tfr.faa.gov, filled and colored by kind: purple VIP movements, red security, orange hazards
(wildfires, disasters), blue space launches, yellow air shows and sports, teal other special
ones. Under them, outlined, the standing restricted airspace from the FAA's ArcGIS layers:
the special flight rules areas (the Washington DC SFRA, surface to FL180, and the FRZ
around Reagan National), the prohibited areas (P-56 over the Mall and White House, P-40 at
Camp David...), and the stadiums of 30,000 seats or more as the 3 NM circles of the blanket
sporting-event restriction, which applies only from an hour before to an hour after events
(their times aren't published).

Click one for its kind, NOTAM, and for a TFR each area's rule, floor and ceiling, and when
it's in force (coming, in force, ended), with the NOTAM's text; a TFR's NOTAM is fetched
when it's selected. The TFRs are asked for every 5 minutes; the standing airspace, which
changes on the 56-day chart cycle, once and kept a week. Not for navigation: check NOTAMs
before flying. The FAA publishes no restrictions by county; special events appear only once
their TFR is issued.

## Wildfires

```
mapterm --fires --at 40,-112 -z 4
```

US wildfires from the National Interagency Fire Center's WFIGS service (public, no key):
every current incident as a point, and the perimeter of each fire still burning. Wildfires
are ✹, red under 50% contained, orange to 99%, grey once contained; prescribed burns are a
green ◇. Fires of 1,000 acres or more show their names. Perimeters are translucent areas in
the fire's color (image tiles where the terminal shows images, braille elsewhere). The status
line has the count (✹ 153 wildfires · 45 perimeters), and the legend counts them by
containment.

Click a fire, or its perimeter, for its size, containment, fire behavior, cause, when it was
discovered and last updated, the people assigned, and whether its perimeter is mapped. For
evacuations, follow local officials. NIFC caches the layers for 5 minutes, and mapterm asks
every 5 minutes with each layer's ETag. With `--fires` the map switches to `mapterm-weather`.

## Earthquakes

```
mapterm --quakes --at 20,-150 -z 2          # the past day, worldwide
mapterm --quakes week                       # the past week, M2.5 and up
```

Earthquakes from the USGS real-time feeds (public domain, no key): `hour` or `day` (the
default) has every magnitude, `week` M2.5 and up, `month` M4.5 and up. As on USGS's own map,
the symbol grows with the magnitude (· under 2.5, • from 2.5, ● from 4.5, ⬤ from 6) and the
color goes by age: red the past hour, orange the past day, yellow the past week. Quakes from
M4.5 show their magnitude. The status line has how many and the largest (◉ 254 quakes (past
day) · M5.7), and the legend counts them by age.

Click one for its magnitude and type, where, when, depth, "Did You Feel It?" reports, USGS's
PAGER alert level, the tsunami flag (a large quake in an oceanic region, not a warning),
whether it's reviewed or automatic, and its USGS event page. The feeds also list quarry
blasts and ice quakes; their panel says so.

USGS updates the feeds every minute, and mapterm asks once a minute with
`If-Modified-Since`.

## Traffic speeds

```
mapterm --traffic --at 39.0,-76.9 -z 10
mapterm --traffic --route 'Bethesda, MD' 'Baltimore, MD'
```

`--traffic` shows Maryland's CHART speed sensors (MDOT SHA's public data feed, no key,
asked once a minute): a dot per working sensor in its slowest direction's color, green 50+
mph, yellow 35–50, orange 20–35, red under 20, with each direction's speed and heading
labeled from zoom 10. Offline sensors, and readings over half an hour old, are left out.
The status line counts the sensors and those under 35 mph.

With a route, mapterm works out its time with traffic: where the route passes a sensor
going the same way, the sensor's speed stands in for about a mile around it, and the rest
keeps Valhalla's free-flow speed. Each route choice shows both (`45 min → 52 min`).
Sensors are on the main highways only, so it's a rough guide.

## Directions

```
mapterm --route 'Alexandria, VA' 'Annapolis, MD'
mapterm --route here 38.98,-76.49 --closures       # from where you are, around closed roads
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

With `--closures`, routes avoid the closed roads near the trip: once the closures are in,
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
