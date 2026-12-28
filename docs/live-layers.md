# Live layers

Things that move or change while the map is open: where you are, directions, and what plugins
bring: aircraft, ships, satellites, weather and the rest.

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

## Plugins

```
mapterm --plugin aircraft --at 38.85,-77.04 -z 10       # live aircraft (ADS-B)
mapterm --plugin ships --at 38.98,-76.45 -z 10          # ships (AIS; needs a free key)
mapterm --plugin satellites --at here -z 3              # every active satellite, and when they pass
mapterm --plugin sondes --at 43.3,-77.6 -z 7            # weather balloons
mapterm --plugin streetview --at 39.414,-77.41 -z 16    # street-level photos (needs your token)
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

What moves (aircraft, ships, balloons, satellites) glides: mapterm keeps each report with the
time it was true and draws things a little in the past, between two real reports, so they
follow their turns instead of jumping. Trails fade behind them, as an image under the text
where the terminal shows images.

| Key | Does |
| --- | --- |
| click, `tab` | select one (from the middle of the map outward): its panel |
| `f` | follow it |
| `p` | find one by name, or pick what a plugin offers (a country's satellites, those with FM radios) |
| `C` | a plugin's next look at the same thing (satellites by orbit, country or mission) |
| `esc` | close the panel |

A panel can have keys of its own, listed on its last line: from a street-level photo, `tab`
is the next one nearby and `w` walks.

Some plugins read a key of yours from the environment: `CENSUS_API_KEY`, or
`AISSTREAM_API_KEY` for ships, `MAPILLARY_TOKEN` for street view... Set the variable, or keep the key in
your password manager and name a command that prints it; only a plugin that asks for that key
gets it. `--plugin-set` gives a plugin a setting the same way:

```
mapterm --plugin census --plugin-key CENSUS_API_KEY 'pass census/key'
mapterm --plugin aircraft --plugin-set ADSB_RADIUS 100
mapterm --plugin satellites --plugin-set SATELLITES_COUNTRY china
```

A plugin that wants to know where you are (to say how far a ship is, or when a satellite
passes over) is told once mapterm knows: after `g` or `--at here`. It stays on this computer.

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
satellites by orbit or by country, aircraft by altitude, ships by kind. **`K`** hides or
shows them. Images under the text (satellite dots, trails, tracks) keep clear of the
legend boxes.
