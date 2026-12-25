#!/usr/bin/env python3
"""Differential fuzzing: two builds of the validator must write the same reports.

A change of the engine that is not meant to change a report must not change one. The committed
feeds and the real ones cannot promise that: they hold few of the odd cells, row orders and
repetitions that a faster code path gets wrong. This tool makes small feeds full of them by the
thousand, runs both builds on each and compares the reports.

Commands:
  feeds     random feeds
  archives  ZIP archives with a member that is damaged or there twice, made from random feeds or
            from the given ones
  compare   the given feeds as they are: archives, feed folders, or folders that hold them

Exit codes:
  0  both builds wrote the same reports
  1  a report differs, or a build crashed or ran out of time
  2  the comparison could not be made

See docs/differential-fuzzing.md.
"""
from __future__ import annotations

import argparse
import concurrent.futures
import datetime as dt
import filecmp
import itertools
import json
import os
import random
import re
import shlex
import shutil
import struct
import subprocess
import sys
import time
import traceback
import zipfile
import zlib
from collections import Counter
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
RULES_MD = REPO / "docs" / "rules.md"
DEFAULT_OUT = REPO / "target" / "differential-fuzz"

# Every run judges a feed as of this day, and the calendars of random feeds are laid around it.
VALIDATION_DATE = dt.date(2026, 7, 1)

DEFAULT_FLAGS = ["", "--thorough", "--google_rules", "--thorough --google_rules --country_code US"]

# The report must not depend on the number of threads, so the new build gets another one each time.
BASE_THREADS = 2
NEW_THREADS = (1, 2, 4)


# --------------------------------------------------------------------------- #
# Random feeds: what a cell may hold
# --------------------------------------------------------------------------- #

# The columns the validator reads. `*` marks a required one, `?` one that the specification does
# not know although the validator's data model has it.
COLUMNS = {
    file: names.split()
    for file, names in {
        "agency.txt": """agency_id agency_name* agency_url* agency_timezone* agency_lang
            agency_phone agency_fare_url agency_email cemv_support""",
        "areas.txt": "area_id* area_name",
        "attributions.txt": """attribution_id agency_id route_id trip_id organization_name*
            is_producer is_operator is_authority attribution_url attribution_email
            attribution_phone""",
        "booking_rules.txt": """booking_rule_id* booking_type* prior_notice_duration_min
            prior_notice_duration_max prior_notice_start_day prior_notice_start_time
            prior_notice_last_day prior_notice_last_time prior_notice_service_id message
            pickup_message drop_off_message phone_number info_url booking_url""",
        "calendar.txt": """service_id* monday* tuesday* wednesday* thursday* friday* saturday*
            sunday* start_date* end_date*""",
        "calendar_dates.txt": "service_id* date* exception_type*",
        "fare_attributes.txt": """fare_id* price* currency_type* payment_method* transfers
            agency_id transfer_duration ic_price?""",
        "fare_leg_join_rules.txt": """from_network_id* to_network_id* from_stop_id to_stop_id
            from_area_id to_area_id""",
        "fare_leg_rules.txt": """leg_group_id network_id from_area_id to_area_id
            from_timeframe_group_id to_timeframe_group_id fare_product_id* rule_priority""",
        "fare_media.txt": "fare_media_id* fare_media_name fare_media_type*",
        "fare_products.txt": """fare_product_id* fare_product_name amount* currency*
            fare_media_id rider_category_id""",
        "fare_rules.txt": """fare_id* route_id origin_id destination_id contains_id
            contains_route_id?""",
        "fare_transfer_rules.txt": """from_leg_group_id to_leg_group_id duration_limit
            duration_limit_type fare_transfer_type* transfer_count fare_product_id""",
        "feed_info.txt": """feed_publisher_name* feed_publisher_url* feed_lang* feed_start_date
            feed_end_date feed_version feed_contact_email feed_contact_url default_lang""",
        "frequencies.txt": "trip_id* start_time* end_time* headway_secs* exact_times",
        "levels.txt": "level_id* level_index* level_name",
        "licenses.txt": "licensed_table_name license_spdx_id custom_license_url",
        "location_group_stops.txt": "location_group_id* stop_id*",
        "location_groups.txt": "location_group_id* location_group_name location_group_desc",
        "networks.txt": "network_id* network_name",
        "pathways.txt": """pathway_id* from_stop_id* to_stop_id* pathway_mode* is_bidirectional*
            length traversal_time stair_count max_slope min_width signposted_as
            reversed_signposted_as""",
        "rider_categories.txt": """rider_category_id* rider_category_name*
            is_default_fare_category* eligibility_url""",
        "route_networks.txt": "route_id* network_id*",
        "routes.txt": """route_id* agency_id route_short_name route_long_name route_desc
            route_type* route_url route_color route_text_color route_sort_order continuous_pickup
            continuous_drop_off network_id route_branding_url cemv_support checkin_duration?""",
        "shapes.txt": """shape_id* shape_pt_lat* shape_pt_lon* shape_pt_sequence*
            shape_dist_traveled""",
        "stop_areas.txt": "area_id* stop_id*",
        "stop_times.txt": """trip_id* arrival_time departure_time stop_id location_group_id
            location_id stop_sequence* stop_headsign pickup_type drop_off_type
            pickup_booking_rule_id drop_off_booking_rule_id continuous_pickup continuous_drop_off
            shape_dist_traveled timepoint start_pickup_drop_off_window end_pickup_drop_off_window
            stop_direction_name?""",
        "stops.txt": """stop_id* stop_code stop_name tts_stop_name stop_desc stop_lat stop_lon
            zone_id stop_url location_type parent_station stop_timezone wheelchair_boarding
            level_id platform_code stop_access stop_address? stop_city? stop_region?
            stop_postcode? stop_country? stop_phone? signposted_as? vehicle_type?""",
        "timeframes.txt": "timeframe_group_id start_time end_time service_id*",
        "transfers.txt": """from_stop_id to_stop_id transfer_type min_transfer_time from_route_id
            to_route_id from_trip_id to_trip_id""",
        "translations.txt": """table_name* field_name* language* translation* record_id
            record_sub_id field_value""",
        "trips.txt": """route_id* service_id* trip_id* trip_headsign trip_short_name direction_id
            block_id shape_id wheelchair_accessible bikes_allowed cars_allowed
            safe_duration_factor safe_duration_offset continuous_pickup continuous_drop_off""",
    }.items()
}

ENUMS = {
    column: values.split()
    for values, columns in {
        "0 1": """direction_id exact_times is_authority is_bidirectional is_default_fare_category
            is_operator is_producer payment_method stop_access timepoint monday tuesday wednesday
            thursday friday saturday sunday""",
        "1 2": "exception_type",
        "0 1 2": """bikes_allowed booking_type cars_allowed cemv_support fare_transfer_type
            transfers wheelchair_accessible wheelchair_boarding""",
        "0 1 2 3": """continuous_drop_off continuous_pickup drop_off_type duration_limit_type
            pickup_type""",
        "0 1 2 3 4": "fare_media_type location_type",
        "0 1 2 3 4 5": "transfer_type",
        "1 2 3 4 5 6 7": "pathway_mode",
        "0 1 2 3 4 5 6 7 11 12 100 700 900": "route_type vehicle_type",
    }.items()
    for column in columns.split()
}

# The kind of value in the other columns. What is in no list here is an id or a text.
KINDS = {
    column: kind
    for kind, columns in {
        "color": "route_color route_text_color",
        "currency": "currency currency_type",
        "date": "date end_date feed_end_date feed_start_date start_date",
        "email": "agency_email attribution_email feed_contact_email",
        "integer": """checkin_duration duration_limit headway_secs min_transfer_time
            prior_notice_duration_max prior_notice_duration_min prior_notice_last_day
            prior_notice_start_day route_sort_order rule_priority shape_pt_sequence
            stop_sequence transfer_duration traversal_time""",
        "language": "agency_lang default_lang feed_lang language",
        "latitude": "shape_pt_lat stop_lat",
        "license": "license_spdx_id",
        "longitude": "shape_pt_lon stop_lon",
        "money": "amount price",
        "number": """length min_width safe_duration_factor safe_duration_offset
            shape_dist_traveled""",
        "phone": "agency_phone attribution_phone phone_number stop_phone",
        "signed": "level_index max_slope stair_count transfer_count",
        "smart card": "ic_price",
        "table": "licensed_table_name table_name",
        "time": """arrival_time departure_time end_pickup_drop_off_window end_time
            prior_notice_last_time prior_notice_start_time start_pickup_drop_off_window
            start_time""",
        "timezone": "agency_timezone stop_timezone",
        "url": """agency_fare_url agency_url attribution_url booking_url custom_license_url
            eligibility_url feed_contact_url feed_publisher_url info_url route_branding_url
            route_url stop_url""",
    }.items()
    for column in columns.split()
}

# For each kind: usual values, valid but rare ones, and ones the loader rejects.
VALUES = {
    kind: tuple(values.split("|") for values in groups)
    for kind, groups in {
        "color": (
            "FFFFFF|000000|FF0000|00AA55",
            "ffffff|808080|7F7F7F",
            "#FFFFFF|0x00ff00|FFF|FFFF|red|GGGGGG",
        ),
        "currency": ("EUR|USD", "JPY|KWD|CLF|XXX", "EURO|eur|Z"),
        "date": (
            "20260501|20260615|20260701|20260720|20261231|20270630",
            "19000101|20240229|20991231",
            "20260231|2026-07-01|2026/7/1|01-05-2026|2026-07|20261301|2026070|today",
        ),
        "email": (
            "info@example.com|help@example.org",
            "a+b@sub.example.com|x@example.museum",
            "info|a@b|a b@example.com|@example.com|a@b@example.com|a@.example.com"
            "|mailto:info@example.com|<info@example.com>",
        ),
        "enum": ("0|1", "9|-1|01|+1", "x|1.0|1e0|99999999999999999999"),
        "id": ("GONE", "gone|\u00fc1|with space|x\x07|0", "bad\ufffdid"),
        "integer": (
            "1|2|5|30|600",
            "0|007|+5|3601|2147483647",
            "-1|1.5|x|1e3|2147483648|99999999999999999999|--1",
        ),
        "language": ("en|nl|de", "EN|pt-BR|zh-Hant-TW|mul|de-DE", "english|e|en_US|12|en-x|en-!!"),
        "latitude": (
            "52.1",
            "0|-0.0|1e-7|-1E-8|0.00000004|+52.1|52.1000000000000014|89.5|90|-90.0|.5|5.|5.21e1"
            "|52.1d|0x1p3|0x1.a0cccccccccccdp+5|0x.d0666666666668p6",
            "91|-90.0000001|N52.1|52,1|NaN|Infinity|--1|x|0x1p",
        ),
        "license": ("CC0-1.0|MIT|GPL-2.0|My-License", "mit|0", "x y"),
        "longitude": (
            "5.1",
            "0|-0.0|1e-7|-1E-8|0.00000004|+5.1|5.1000000000000014|179.999999|180|-180.0|.5|5.|5.1e0"
            "|5.1f|0x1p3|0x51.99999999999981p-4",
            "181|-180.0000001|E5.1|5,1|NaN|-Infinity|1_0|x",
        ),
        "money": ("2.50|0.00|10.00", "3|1.234|-1|-2.50|+1.00|1000", "free|1,50|1.2.3|NaN"),
        "number": (
            "0.5|1|3.25|12",
            "0|-0.0|1e3|1E-7|.5|5.|+1.5|1d|0x1p3|0x1p-1060|1e308|0.1000000000000000055511",
            "-2.5|x|1,5|NaN|Infinity|--1|1_000",
        ),
        "phone": ("+31 20 123 4567|555-0100-200", "12|(02) 1234|1-800-TRANSIT", "none|x|+"),
        "signed": ("1|5|12", "0|-1|-5|+2", "1.5|x"),
        "smart card": ("-1|2.50|-2.50", "0|-0.5", "free|1,50"),
        "table": ("stops|routes|locations.geojson|nope", "STOPS|stop_times.txt|locations", "x y"),
        "text": (
            "Central Station|Main Street|Old Town|Harbour, Gate 2|Airport Express",
            "MAIN STREET|main street|x|Caf\u00e9 Zo\u00eb|\u540d\u53e4\u5c4b|\u0416|\U0001f68b"
            '|say "hi"|50%| a |\u00a0|0',
            "two\nlines|\ufffd|a\rb",
        ),
        "time": (
            "08:00:00|08:30:00|12:15:00|23:59:59",
            "0:00:00|8:05:00|00:00:00|24:00:00|27:15:00|99:59:59|100:00:00",
            "25:61:00|8:0:0|08:00|07:30:00.000|07:30:00.5|-1:00:00|noon|1000:00:00",
        ),
        "timezone": (
            "Europe/Amsterdam",
            "America/New_York|UTC|US/Pacific|Etc/GMT+5",
            "Mars/Base|CET+1",
        ),
        "url": (
            "https://example.com|https://example.com/a|https://example.org/b?c=d",
            "HTTP://EXAMPLE.com|https://example.com/\u00fc|ftp://example.com"
            "|https://example.com/a b",
            "example.com|www|http://|https://[x",
        ),
    }.items()
}

# Columns that hold an id defined under another name.
REFERENCES = {
    "contains_id": "zone_id",
    "contains_route_id": "route_id",
    "destination_id": "zone_id",
    "origin_id": "zone_id",
    "parent_station": "stop_id",
    "prior_notice_service_id": "service_id",
}
WEEKDAYS = "monday tuesday wednesday thursday friday saturday sunday".split()


def id_kind(column: str) -> str | None:
    """The column that defines the ids of this one: `stop_id` for `from_stop_id`. None for no id."""
    if column in ENUMS or column in KINDS:
        return None
    column = REFERENCES.get(column, column)
    for prefix in ("from_", "to_", "pickup_", "drop_off_"):
        column = column.removeprefix(prefix)
    return column if column.endswith("_id") else None


def value_groups(column: str) -> tuple[list[str], list[str], list[str]]:
    if id_kind(column):
        return VALUES["id"]
    if column in ENUMS:
        return ENUMS[column], *VALUES["enum"][1:]
    return VALUES[KINDS.get(column, "text")]


class Dice:
    """Random choices that are the same for a seed on every machine and with every Python version.

    Python promises that for `random()` alone, so all other choices are made from it.
    """

    def __init__(self, seed: str):
        self.random = random.Random(seed).random

    def chance(self, share: float) -> bool:
        return self.random() < share

    def below(self, limit: int) -> int:
        return int(self.random() * limit)

    def between(self, low: int, high: int) -> int:
        return low + self.below(high - low + 1)

    def spread(self, width: float) -> float:
        return (2 * self.random() - 1) * width

    def whole(self, number: float) -> int:
        """`number` rounded up or down, so that it comes out right on average."""
        return int(number + self.random())

    def pick(self, items):
        return items[self.below(len(items))]

    def shuffled(self, items) -> list:
        order = sorted((self.random(), place) for place in range(len(items)))
        return [items[place] for _, place in order]


# --------------------------------------------------------------------------- #
# Random feeds: a plausible network, mistakes in it, and an odd way to write it
# --------------------------------------------------------------------------- #
def clock(seconds: int) -> str:
    return f"{seconds // 3600:02}:{seconds // 60 % 60:02}:{seconds % 60:02}"


def degrees_east(lon: float) -> float:
    """The longitude of a walk that may have passed the 180th meridian."""
    return (lon + 180) % 360 - 180


def day(offset: int) -> str:
    return (VALIDATION_DATE + dt.timedelta(days=offset)).strftime("%Y%m%d")


class Feed:
    """One random feed. The same name always gives the same files."""

    def __init__(self, name: str):
        self.dice = dice = Dice(name)
        # Shares of cells and rows with one of three kinds of trouble. Whatever the loader rejects
        # switches off the checks of the whole feed, so most feeds are free of the last kind.
        self.sloppy = dice.pick([0, 0, 0.002, 0.01, 0.05])  # a value that is wrong in its place
        self.untidy = dice.pick([0, 0, 0.005, 0.05])  # a valid but odd way to write a row
        self.broken = dice.pick([0, 0, 0, 0, 0, 0, 0.002, 0.02])  # what the loader rejects
        self.id_ends = dice.pick(
            [[""], [""], ["", "", "\u00e9", " x", "-longer-than-24-bytes-in-utf-8"]]
        )
        self.bare_ids = dice.chance(0.1)  # ids are plain numbers, the same ones in all tables
        # A few feeds are large enough for more notices of a kind than the report lists.
        self.size = 40 if dice.chance(0.005) else 1
        self.places = dice.pick([4, 5, 6, 6, 7, 8, 12, 17])  # decimals of the points of shapes
        self.filled: dict[tuple[str, str], float] = {}
        self.ids: dict[str, list[str]] = {
            "block_id": ["B1", "B2", "B3"],
            "leg_group_id": ["LG1", "LG2"],
            "timeframe_group_id": ["TF1", "TF2"],
            "zone_id": ["Z1", "Z2", "Z3"],
        }
        self.tables: dict[str, list[dict[str, str]]] = {}
        self.position: dict[str, tuple[float, float]] = {}
        self.served: list[str] = []
        self.stations: dict[str, list[str]] = {}
        self.geojson: dict | None = None

        self.add_agencies()
        self.add_services()
        if dice.chance(0.3):
            self.add_levels()
        self.add_stops()
        if dice.chance(0.3):
            self.add_fares_v2()
        self.add_routes()
        if dice.chance(0.25):
            self.add_flexible_zones()
        self.add_trips()
        for share, add in (
            (0.7, self.add_feed_info),
            (0.2, self.add_frequencies),
            (0.3, self.add_transfers),
            (0.2, self.add_fares_v1),
            (0.2, self.add_translations),
            (0.2, self.add_attributions),
            (0.1, self.add_licenses),
        ):
            if dice.chance(share):
                add()
        self.make_mistakes()

    # -- building blocks ---------------------------------------------------- #
    def new_id(self, column: str, prefix: str) -> str:
        known = self.ids.setdefault(column, [])
        known.append(f"{'' if self.bare_ids else prefix}{len(known)}{self.dice.pick(self.id_ends)}")
        return known[-1]

    def some(self, low: int, high: int) -> range:
        return range(self.size * self.dice.between(low, high))

    def value(self, column: str) -> str:
        """A usual value for the column, or an existing id if it holds one."""
        defined_in = id_kind(column)
        if defined_in:
            known = self.ids.get(defined_in)
            return self.dice.pick(known) if known else ""
        return self.dice.pick(value_groups(column)[0])

    def row(self, file: str, **cells) -> dict[str, str]:
        """A row with the given cells. A feed fills an optional column always, never or at times."""
        row = {}
        for name in COLUMNS[file]:
            column = name.rstrip("*?")
            if column in cells:
                row[column] = str(cells[column])
                continue
            share = 1
            if not name.endswith("*"):
                share = self.filled.get((file, column))
                if share is None:
                    usual = [0, 0, 0, 0.5, 1] if column == name else [0] * 19 + [0.5]
                    share = self.filled[file, column] = self.dice.pick(usual)
            row[column] = self.value(column) if share and self.dice.chance(share) else ""
        return row

    def add(self, file: str, **cells) -> dict[str, str]:
        row = self.row(file, **cells)
        self.tables.setdefault(file, []).append(row)
        return row

    # -- the network -------------------------------------------------------- #
    def add_agencies(self) -> None:
        for _ in range(self.dice.pick([1, 1, 1, 2, 3])):
            self.add("agency.txt", agency_id=self.new_id("agency_id", "A"))

    def add_services(self) -> None:
        dice = self.dice
        for _ in self.some(1, 4):
            service = self.new_id("service_id", "W")
            start = dice.pick([-400, -200, -30, -30, -7, 0, 1, 40, 900])
            end = start + dice.pick([0, 3, 6, 30, 90, 365, 365, 900, -10])
            if dice.chance(0.3):  # The rules draw their lines at a number of days from today.
                end = dice.pick([-1, 0, 6, 7, 8, 30, 31])
            in_calendar = dice.chance(0.85)
            if in_calendar:
                runs = dice.pick(["1111100", "1111111", "0000011", "0010000", "0000000"])
                self.add(
                    "calendar.txt",
                    service_id=service,
                    start_date=day(start),
                    end_date=day(end),
                    **dict(zip(WEEKDAYS, runs)),
                )
            if not in_calendar or dice.chance(0.4):
                first = dice.between(start, max(start, end))
                step = dice.pick([1, 1, 1, 7, 14, 15, 0])
                kind = dice.pick(["1", "2"]) if in_calendar else "1"
                for number in range(dice.between(1, 10)):
                    self.add(
                        "calendar_dates.txt",
                        service_id=service,
                        date=day(first + number * step),
                        exception_type=kind if dice.chance(0.9) else dice.pick(["1", "2"]),
                    )

    def add_levels(self) -> None:
        for index in range(self.dice.between(1, 3)):
            self.add("levels.txt", level_id=self.new_id("level_id", "L"), level_index=index - 1)

    def add_stop(self, kind: str, parent: str, lat: float, lon: float) -> str:
        """Adds a row to stops.txt; `kind` is its location_type."""
        stop = self.new_id("stop_id", "S")
        self.position[stop] = lat, lon
        self.add(
            "stops.txt",
            stop_id=stop,
            stop_lat=f"{lat:.6f}",
            stop_lon=f"{degrees_east(lon):.6f}",
            location_type=kind,
            parent_station=parent,
        )
        if kind in ("", "0"):
            self.served.append(stop)
        return stop

    def add_stops(self) -> None:
        """A walk past stops, some of them stations with platforms, entrances and pathways."""
        dice = self.dice
        lat, lon = dice.pick(
            [
                (52.1, 5.1),
                (52.1, 5.1),
                (69.6, 18.9),
                (-33.9, 151.2),
                (0.0, 0.0),  # The sign changes here,
                (10.0, 179.98),  # the longitude jumps here,
                (88.9, 20.0),  # and here a degree of longitude is short.
            ]
        )
        stride = dice.pick([0.0001, 0.003, 0.02, 0.02, 0.3])
        stations = dice.pick([0, 0, 0.3])
        for _ in self.some(2, 20):
            lat += (dice.random() - 0.25) * stride
            lon += (dice.random() - 0.25) * stride
            if not dice.chance(stations):
                self.add_stop(dice.pick(["", "0"]), "", lat, lon)
                continue
            station = self.add_stop("1", "", lat, lon)
            children = self.stations[station] = []
            for kind in dice.pick(["0", "00", "002", "00234", "0022334"]):
                away = dice.pick([0.0002, 0.0002, 0.003, 0.05])
                parent = dice.pick([station, *children[:2]]) if kind == "4" else station
                place = lat + dice.spread(away), lon + dice.spread(away)
                children.append(self.add_stop(kind, parent, *place))
                if dice.chance(0.05):  # The place of the station counts for it then.
                    self.tables["stops.txt"][-1].update(stop_lat="", stop_lon="")
            for _ in range(dice.pick([0, len(children), 2 * len(children)])):
                self.add(
                    "pathways.txt",
                    pathway_id=self.new_id("pathway_id", "P"),
                    from_stop_id=dice.pick(children),
                    to_stop_id=dice.pick(children),
                )

    def add_routes(self) -> None:
        grouped = self.ids.get("network_id") and self.dice.chance(0.5)
        for _ in self.some(1, 5):
            route = self.new_id("route_id", "R")
            self.add("routes.txt", route_id=route)
            if grouped:
                self.add("route_networks.txt", route_id=route)

    def add_flexible_zones(self) -> None:
        """Booking rules, stop groups and polygons for stop_times without a fixed time."""
        dice = self.dice
        for _ in range(dice.between(1, 4)):
            self.add("booking_rules.txt", booking_rule_id=self.new_id("booking_rule_id", "BR"))
        for _ in range(dice.between(0, 2)):
            group = self.new_id("location_group_id", "G")
            self.add("location_groups.txt", location_group_id=group)
            for _ in range(dice.between(1, 3)):
                self.add("location_group_stops.txt", location_group_id=group)
        features = []
        for _ in range(dice.between(0, 3)):
            ring = self.ring(*self.position[dice.pick(self.ids["stop_id"])])
            polygon = dice.chance(0.8)
            features.append(
                {
                    "type": "Feature",
                    "id": self.new_id("location_id", "Z"),
                    "properties": {"stop_name": self.value("stop_name")},
                    "geometry": {
                        "type": "Polygon" if polygon else "MultiPolygon",
                        "coordinates": [ring] if polygon else [[ring]],
                    },
                }
            )
        if features:
            self.geojson = {"type": "FeatureCollection", "features": features}

    def ring(self, lat: float, lon: float) -> list[list[float]]:
        """A closed line around a place: there above it, back below it, or it crosses itself."""
        dice = self.dice
        size, places = dice.pick([0.001, 0.01, 0.1]), dice.pick([6, 6, 3])
        across = sorted(dice.spread(1) for _ in range(dice.pick([2, 2, 3, 30])))
        corners = [(x, dice.random()) for x in across] + [(x, -dice.random()) for x in across[::-1]]
        if dice.chance(0.15):
            corners = dice.shuffled(corners)
        ring = [[round(lon + x * size, places), round(lat + y * size, places)] for x, y in corners]
        return ring + ring[:1]

    # -- trips -------------------------------------------------------------- #
    def add_shape(self, stops: list[str]) -> tuple[str, list[str]]:
        """A line past the stops. Returns its id and the distance travelled at each stop."""
        dice = self.dice
        shape = self.new_id("shape_id", "SH")
        noise = dice.pick([0, 0.0001, 0.002])
        detail = dice.pick([1, 1, 2, 8])
        measured = dice.chance(0.6)
        lat, lon = self.position[stops[0]]
        travelled, distances = 0.0, []
        for stop in stops:
            for left in range(detail, 0, -1):
                north = (self.position[stop][0] - lat) / left + dice.spread(noise)
                east = (self.position[stop][1] - lon) / left + dice.spread(noise)
                lat, lon = lat + north, lon + east
                travelled += 111 * (abs(north) + abs(east))
                self.add(
                    "shapes.txt",
                    shape_id=shape,
                    shape_pt_lat=f"{lat:.{self.places}f}",
                    shape_pt_lon=f"{degrees_east(lon):.{self.places}f}",
                    shape_pt_sequence=len(self.tables.get("shapes.txt", [])),
                    shape_dist_traveled=f"{travelled:.3f}" if measured else "",
                )
            distances.append(f"{travelled:.3f}" if measured else "")
        return shape, distances

    def add_trips(self) -> None:
        """Patterns of stops and trips on them: at other times, repeated, or changed in one cell."""
        dice = self.dice
        patterns = [self.pattern() for _ in self.some(1, 6)]
        trips = []
        for _ in self.some(1, dice.pick([4, 20, 60, 60, 250])):
            pattern = dice.pick(patterns)
            trip = self.new_id("trip_id", "T")
            if not dice.chance(0.3):
                seconds = dice.below(60) if dice.chance(0.1) else 0
                pattern["start"] = 60 * dice.below(27 * 60) + seconds
            row = self.add("trips.txt", trip_id=trip, **pattern["trip"])
            if dice.chance(0.05):
                self.change_one_cell("trips.txt", row)
            rows = []
            for row, arrival, departure in pattern["stops"]:
                row = dict(row, trip_id=trip)
                if arrival is not None:
                    row["arrival_time"] = clock(pattern["start"] + arrival)
                    row["departure_time"] = clock(pattern["start"] + departure)
                rows.append(row)
            if dice.chance(0.15):
                self.change_one_cell("stop_times.txt", dice.pick(rows))
            trips.append(rows)
        self.tables["stop_times.txt"] = self.in_some_order(trips)

    def change_one_cell(self, file: str, row: dict[str, str]) -> None:
        """Another value in a cell of a trip, or none, or one where there was none."""
        dice = self.dice
        filled = [column for column in row if row[column] and column != "trip_id"]
        empty = [column for column in row if not row[column]]
        column = dice.pick(empty if empty and dice.chance(0.2) else filled)
        if row[column] and f"{column}*" not in COLUMNS[file] and dice.chance(0.2):
            row[column] = ""
        else:
            row[column] = self.neighbour(column, row[column])

    def pattern(self) -> dict:
        """What the trips of a pattern share. The times count from the start of the trip."""
        dice = self.dice
        known = self.served or self.ids["stop_id"]
        stops = dice.shuffled(known) if dice.chance(0.3) else list(known)
        first = dice.below(len(stops))
        stops = stops[first : first + dice.pick([1, 2, 4, 8, 12])]
        if dice.chance(0.2):
            stops += stops[::-1]
        shape, distances = "", [""] * len(stops)
        if dice.chance(0.6):
            shape, distances = self.add_shape(stops)
        sequence, step = dice.pick([(0, 1), (1, 1), (5, 10)])
        pace = dice.pick([[60, 120], [60, 90, 600], [0, 1, 20, 3600], [0, 0, 0, 0, 60]])
        dwells = dice.pick([[0], [0, 0, 30]])
        timed_only_at_ends = dice.chance(0.1)
        time, rows = 0, []
        for number, stop in enumerate(stops):
            cells = {"stop_id": stop, "location_id": "", "location_group_id": ""}
            window = {"start_pickup_drop_off_window": "", "end_pickup_drop_off_window": ""}
            dwell = dice.pick(dwells)
            times = time, time + dwell
            zones = [kind for kind in ("location_id", "location_group_id") if self.ids.get(kind)]
            if zones and dice.chance(0.3):
                kind = dice.pick(zones)
                cells.update({"stop_id": "", kind: self.value(kind)})
                cells.update(pickup_type=dice.pick(["1", "2", "2"]), drop_off_type="2")
                if dice.chance(0.9):
                    window = {
                        "start_pickup_drop_off_window": dice.pick(["08:00:00", "09:00:00"]),
                        "end_pickup_drop_off_window": dice.pick(["10:00:00", "12:00:00"]),
                    }
                times = None, None
            elif timed_only_at_ends and 0 < number < len(stops) - 1:
                times = None, None
            row = self.row(
                "stop_times.txt",
                trip_id="",
                arrival_time="",
                departure_time="",
                stop_sequence=sequence + number * step,
                shape_dist_traveled=distances[number],
                **cells,
                **window,
            )
            rows.append((row, *times))
            time += dwell + dice.pick(pace)
        trip = self.row("trips.txt", shape_id=shape)
        del trip["trip_id"]
        return {"trip": trip, "stops": rows, "start": 8 * 3600}

    def in_some_order(self, trips: list[list[dict]]) -> list[dict]:
        """The rows of all trips: together, in two parts, or anywhere."""
        dice = self.dice
        order = dice.random()
        if order < 0.1:
            return dice.shuffled([row for rows in trips for row in rows])
        if order < 0.2:
            return [row for part in (0, 1) for rows in trips for row in rows[part::2]]
        if order < 0.3:
            trips = [dice.shuffled(rows) for rows in trips]
        return [row for rows in trips for row in rows]

    # -- the other tables --------------------------------------------------- #
    def add_feed_info(self) -> None:
        dice = self.dice
        start = day(dice.pick([-400, -30, 0, 10])) if dice.chance(0.8) else ""
        end = day(dice.pick([-1, 0, 7, 8, 30, 31, 200, 900])) if dice.chance(0.8) else ""
        self.add("feed_info.txt", feed_start_date=start, feed_end_date=end)

    def add_frequencies(self) -> None:
        for _ in self.some(1, 6):
            self.add("frequencies.txt", headway_secs=self.dice.pick([1, 60, 600, 600, 5400]))

    def add_transfers(self) -> None:
        dice = self.dice
        for _ in self.some(1, 10):
            cells = {}
            if dice.chance(0.3):  # The riders stay in the vehicle while it goes on as another trip.
                cells = {column: self.value(column) for column in ("from_trip_id", "to_trip_id")}
                cells["transfer_type"] = dice.pick(["4", "5"])
            self.add("transfers.txt", **cells)

    def add_fares_v1(self) -> None:
        for _ in self.some(1, 3):
            price = self.dice.pick(["", "", self.value("ic_price")])
            self.add("fare_attributes.txt", fare_id=self.new_id("fare_id", "F"), ic_price=price)
        for _ in self.some(0, 4):
            self.add("fare_rules.txt")

    def add_fares_v2(self) -> None:
        dice = self.dice
        for file, column, prefix in (
            ("networks.txt", "network_id", "N"),
            ("areas.txt", "area_id", "AR"),
            ("rider_categories.txt", "rider_category_id", "RC"),
            ("fare_media.txt", "fare_media_id", "FM"),
            ("fare_products.txt", "fare_product_id", "FP"),
        ):
            for _ in range(dice.between(1, 3)):
                self.add(file, **{column: self.new_id(column, prefix)})
        for _ in self.some(0, 4):
            self.add("fare_products.txt")  # One of the products again, for other riders or media.
        for _ in self.some(0, 5):
            self.add("stop_areas.txt")
        for _ in self.some(0, 5):
            hours = sorted(dice.pick([0, 0, 7, 9, 12, 17, 24, 24, 25]) for _ in range(2))
            start, end = (clock(3600 * hour) if hour else "" for hour in hours)
            self.add("timeframes.txt", start_time=start, end_time=end)
        for _ in self.some(0, 5):
            self.add("fare_leg_rules.txt")
        for _ in self.some(0, 5):
            count = dice.pick(["", "", "1", "-1", "0", "-2"])
            self.add("fare_transfer_rules.txt", transfer_count=count)
        for _ in self.some(0, 5):
            self.add("fare_leg_join_rules.txt")

    def add_translations(self) -> None:
        """Translations of cells that exist, named by the record or by the value."""
        dice = self.dice
        for _ in self.some(1, 20):
            file = dice.pick(list(self.tables))
            row = dice.pick(self.tables[file])
            columns = list(row)
            column = dice.pick([name for name in row if row[name] or dice.chance(0.1)] or columns)
            cells = {"record_id": row[columns[0]], "record_sub_id": "", "field_value": ""}
            if file == "stop_times.txt":
                cells["record_sub_id"] = row["stop_sequence"]
            if dice.chance(0.4):
                value = row[column] if dice.chance(0.8) else self.value(column)
                cells = {"record_id": "", "record_sub_id": "", "field_value": value}
                if dice.chance(0.05):
                    cells[dice.pick(["record_id", "record_sub_id"])] = "1"
            self.add(
                "translations.txt", table_name=file.removesuffix(".txt"), field_name=column, **cells
            )

    def add_attributions(self) -> None:
        for _ in self.some(1, 3):
            self.add("attributions.txt", attribution_id=self.new_id("attribution_id", "AT"))

    def add_licenses(self) -> None:
        for _ in range(self.dice.between(1, 4)):
            self.add("licenses.txt")

    # -- mistakes ----------------------------------------------------------- #
    def neighbour(self, column: str, text: str) -> str:
        """A value close to `text`, or another usual one if there is no such thing."""
        kind = KINDS.get(column)
        if re.fullmatch(r"\d+:\d\d:\d\d", text):
            hours, minutes, seconds = map(int, text.split(":"))
            moved = 3600 * hours + 60 * minutes + seconds + self.dice.pick([-60, -1, 1, 60])
            return clock(max(0, moved))
        if re.fullmatch(r"\d+", text) and kind == "integer":
            return str(max(0, int(text) + self.dice.pick([-1, 1])))
        if re.fullmatch(r"-?\d+\.\d+", text):
            places = len(text.partition(".")[2])
            return f"{float(text) + self.dice.pick([-1, 1]) * 10**-places:.{places}f}"
        return self.value(column)

    def make_mistakes(self) -> None:
        dice = self.dice
        for file, rows in self.tables.items():
            columns = [name.rstrip("*?") for name in COLUMNS[file]]
            required = {name.rstrip("*") for name in COLUMNS[file] if name.endswith("*")}
            cells = len(rows) * len(columns)
            if dice.chance(0.05):
                rows[:] = dice.shuffled(rows)
            few = 1 if self.sloppy and dice.chance(0.2) else 0  # Small tables need their share too.
            for _ in range(few + dice.whole(cells * self.sloppy)):
                row, column = dice.pick(rows), dice.pick(columns)
                other = dice.pick(rows)[column]
                row[column] = dice.pick(
                    [
                        dice.pick(value_groups(column)[1]),
                        self.neighbour(column, row[column]),
                        row[column] if column in required and not other else other,
                    ]
                )
            for _ in range(dice.whole(len(rows) * self.sloppy)):
                row = rows.pop(dice.below(len(rows)))
                for _ in range(dice.pick([0, 1, 1, 2]) or not rows):
                    rows.insert(dice.below(len(rows) + 1), dict(row))
            for _ in range(dice.whole(cells * self.broken)):
                row, column = dice.pick(rows), dice.pick(columns)
                row[column] = dice.pick(value_groups(column)[2] + [""] * (column in required))
        if self.geojson and self.sloppy:
            for _ in range(dice.below(4)):
                self.spoil_locations(self.geojson)
            if dice.chance(0.05):
                del self.geojson["features"]

    def spoil_locations(self, collection: dict) -> None:
        dice = self.dice
        feature = dice.pick(collection["features"])
        shape = feature.get("geometry")
        shape = shape if isinstance(shape, dict) else feature
        part = dice.pick([collection, feature, feature, shape, shape])
        key = dice.pick([key for key in part if key != "features"] or ["type"])
        what = dice.below(7)
        if what == 0:
            part.pop(key, None)
        elif what == 1:
            part[dice.pick(["note", "bbox"])] = 1
        elif what == 2:
            part[key] = dice.pick([None, 7, "", "Point", ["x"], {}])
        elif what == 3:
            collection["features"].append(dict(feature))
        elif what == 4:
            part["type"] = dice.pick(["Feature", "FeatureCollection", "Polygon", "Point"])
        elif what == 5:
            ring = [[0, 0], [0, 89.5], dice.pick([[1, 1], [1], ["x", 1], [1, "x"], "x"])]
            shape["coordinates"] = dice.pick([[ring], [[ring]], [ring[0]], [7]])
        else:
            feature["id"] = dice.pick([self.value("location_id"), self.value("stop_id"), " Z9 "])

    # -- the way it is written ---------------------------------------------- #
    def files(self) -> dict[str, bytes]:
        dice = self.dice
        files = {file: self.csv(file) for file in self.tables}
        if self.geojson is not None:
            text = json.dumps(self.geojson, indent=dice.pick([None, 2]))
            if self.broken and dice.chance(0.2):
                text = text[: dice.below(len(text))]
            files["locations.geojson"] = text.encode()
        if dice.chance(0.1):
            other = dice.pick(["notes.txt", "Stops.txt", "stops.csv", "__MACOSX/._stops.txt"])
            files[other] = b"a,b\n1,2\n"
        if dice.chance(0.1):
            file = dice.pick(list(files))
            data = files.pop(file)
            what = dice.pick(["gone", "moved", "renamed", "empty", "header"])
            if what == "moved":
                files[f"feed/{file}"] = data
            elif what == "renamed":
                files[file.upper()] = data
            elif what == "empty":
                files[file] = b""
            elif what == "header":
                files[file] = data[: data.find(b"\n") + 1]
        if dice.chance(0.2):
            files = {file: files[file] for file in dice.shuffled(list(files))}
        return files

    def csv(self, file: str) -> bytes:
        dice = self.dice
        rows = self.tables[file]
        known = [name.rstrip("*?") for name in COLUMNS[file]]
        header = [column for column in known if any(row[column] for row in rows)] or known
        if dice.chance(0.2):
            header = dice.shuffled(header)
        if dice.chance(0.05):
            header.append(dice.pick(["note", header[0].upper()]))
        names = list(header)
        if self.broken and dice.chance(0.1):
            place = dice.below(len(names))
            names[place] = dice.pick(["", names[0], names[place] + "x"])
        if self.broken and dice.chance(0.01):
            names += [f"more_{number}" for number in range(600)]  # The parser stops at 512.
        quote_all = dice.chance(0.1)
        if quote_all and dice.chance(0.7):
            names = [self.quoted(name) for name in names]
        if self.untidy and dice.chance(0.05):
            place = dice.below(len(names))
            names[place] = self.padded(names[place])

        lines = [",".join(names)]
        if self.untidy and dice.chance(0.05):
            lines.insert(0, "")
        if self.broken and dice.chance(0.05):
            lines.insert(0, "  ")
        for row in rows:
            cells = [row.get(column, "n") for column in header]
            cells = [self.quoted(cell) if quote_all else self.plain(cell) for cell in cells]
            if self.untidy and dice.chance(self.untidy):
                place = dice.below(len(cells))
                cells[place] = self.padded(cells[place])
            if self.broken and dice.chance(self.broken):
                place = dice.below(len(cells))
                cells = dice.pick(
                    [
                        cells[:-1],
                        cells + ["extra"] * dice.pick([1, 1, 600]),
                        cells[:place] + [f'"{cells[place]}" x'] + cells[place + 1 :],
                        cells[:place] + [f"{cells[place]}\""] + cells[place + 1 :],
                        cells[:place] + [f"\"{cells[place]}"] + cells[place + 1 :],
                        cells[:place] + ["y" * 5000] + cells[place + 1 :],
                    ]
                )
            lines.append(",".join(cells))
            if self.untidy and dice.chance(self.untidy):
                lines.append(dice.pick(["", " ", "," * (len(header) - 1)]))
        ends = [dice.pick(["\n", "\n", "\r\n"])] * len(lines)
        if not dice.chance(0.8):
            ends[-1] = ""
        if self.untidy and dice.chance(0.04):
            ends[dice.below(len(ends))] = dice.pick(["\r", "\r\r\n", "\n\n"])
        data = "".join(line + end for line, end in zip(lines, ends)).encode()
        if self.broken and dice.chance(0.1):
            place = dice.below(len(data))
            data = data[:place] + b"\xff" + data[place:]
        marks = 1 if dice.chance(0.05) else 0
        if self.broken and dice.chance(0.02):
            marks = 2
        return b"\xef\xbb\xbf" * marks + data

    def padded(self, cell: str) -> str:
        """The cell in quotes or between spaces, in one of the ways that readers disagree about."""
        quoted = cell if cell.startswith('"') else f'"{cell}"'
        return self.dice.pick(
            [quoted, f" {quoted}", f"{quoted} ", f" {cell}\t", f'" {quoted[1:]}']
        )

    @staticmethod
    def quoted(cell: str) -> str:
        return '"' + cell.replace('"', '""') + '"'

    @classmethod
    def plain(cls, cell: str) -> str:
        """The cell without quotes, unless it would be read as something else."""
        special = any(char in cell for char in ',"\r\n') or cell != cell.strip(" \t")
        return cls.quoted(cell) if special else cell


def write_archive(files: dict[str, bytes], path: Path) -> None:
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as archive:
        for name, data in files.items():
            archive.writestr(zipfile.ZipInfo(name), data, zipfile.ZIP_DEFLATED)


# --------------------------------------------------------------------------- #
# Damaged archives
# --------------------------------------------------------------------------- #
DAMAGES = """none bits cut zeros noise tail checksum size packed_size method twice
    end_of_archive""".split()


def deflate(dice: Dice, data: bytes) -> bytes:
    """Raw DEFLATE at some level, with some window and with blocks that end anywhere."""
    level, window = dice.pick([1, 3, 6, 9]), dice.pick([9, 12, 15, 15])
    packer = zlib.compressobj(level, zlib.DEFLATED, -window, 8, dice.pick([0, 0, 1, 2, 3, 4]))
    parts, place = [], 0
    while place < len(data):
        size = dice.pick([len(data), dice.between(1, 5000), 1 << 15])
        parts.append(packer.compress(data[place : place + size]))
        place += size
        if dice.chance(0.3):
            parts.append(packer.flush(dice.pick([zlib.Z_SYNC_FLUSH, zlib.Z_FULL_FLUSH])))
    return b"".join(parts) + packer.flush()


def damaged(dice: Dice, damage: str, body: bytes) -> bytes:
    """The packed bytes of a member with some of them changed, gone or added."""
    if damage == "tail":
        return body + b"more bytes behind the end"
    place = dice.below(len(body) + 1)
    size = min(dice.pick([1, 16, 400]), len(body) - place)
    if damage == "bits" and size:
        return body[:place] + bytes([body[place] ^ 1 << dice.below(8)]) + body[place + 1 :]
    if damage == "cut":
        return body[:place]
    if damage == "zeros":
        return body[:place] + bytes(size) + body[place + size :]
    if damage == "noise":
        return bytes(dice.below(256) for _ in body[:3000])
    return body


def write_damaged_archive(dice: Dice, files: dict[str, bytes], path: Path) -> None:
    """A ZIP archive in which one member is damaged after it was packed, or is there twice.

    The headers are written by hand because `zipfile` would not write wrong ones.
    """
    damage, victim = dice.pick(DAMAGES), dice.pick(list(files))
    members = list(files.items())
    if damage == "twice":  # Two members of one name, of which one lacks some rows.
        shorter = files[victim][: dice.below(len(files[victim]) + 1)]
        members.insert(dice.below(len(members) + 1), (victim, shorter))
    archive, directory = b"", b""
    for name, data in members:
        method = dice.pick([0] + 9 * [8])
        body = deflate(dice, data) if method else data
        harm = damage if name == victim else "none"
        body = damaged(dice, harm, body)
        checksum, packed, size = zlib.crc32(data), len(body), len(data)
        if harm == "checksum":
            checksum ^= 1 << dice.below(32)
        elif harm == "size":
            size = max(0, size + dice.pick([-1, 1, -1000, 1000, 10**7]))
        elif harm == "packed_size":
            packed = max(0, packed + dice.pick([-1, 1, -50, 50]))
        elif harm == "method":
            method = dice.pick([0, 8, 9, 12, 93, 99])
        # Bit 3 moves the checksum and the sizes behind the data; the directory has them anyway.
        behind = dice.chance(0.3)
        flags, sums = (8, (0, 0, 0)) if behind else (0, (checksum, packed, size))
        known = struct.pack("<HHHHH", 20, flags, method, 0, 0x21)
        place, name = len(archive), name.encode()
        archive += b"PK\3\4" + known + struct.pack("<IIIHH", *sums, len(name), 0) + name + body
        if behind:
            archive += b"PK\7\x08" + struct.pack("<III", checksum, packed, size)
        directory += b"PK\1\2" + struct.pack("<H", 20) + known
        directory += struct.pack("<III", checksum, packed, size)
        directory += struct.pack("<HHHHHII", len(name), 0, 0, 0, 0, 0, place) + name
    count = len(members)
    ends = struct.pack("<HHHHIIH", 0, 0, count, count, len(directory), len(archive), 0)
    archive += directory + b"PK\5\6" + ends
    if damage == "end_of_archive":
        archive = archive[: dice.below(len(archive))]
    path.write_bytes(archive)


def read_feed(feed: Path) -> dict[str, bytes]:
    if feed.is_dir():
        return {file.name: file.read_bytes() for file in sorted(feed.iterdir()) if file.is_file()}
    with zipfile.ZipFile(feed) as archive:
        members = [info for info in archive.infolist() if not info.is_dir()]
        return {info.filename: archive.read(info) for info in members}


def find_feeds(paths: list[Path], readable: bool) -> list[Path]:
    """The archives and feed folders in the given places, or only those that can be read."""
    feeds = []
    for path in paths:
        found = [path] if path.is_file() else []
        for folder, folders, files in os.walk(path):
            folders.sort()
            if any(file.endswith((".txt", ".geojson")) for file in files):
                found.append(Path(folder))
            found += [Path(folder, file) for file in sorted(files) if file.endswith(".zip")]
        if readable:
            found = [feed for feed in found if feed.is_dir() or zipfile.is_zipfile(feed)]
        if not found:
            raise FileNotFoundError(f"no feed in {path}")
        feeds += found
    return feeds


# --------------------------------------------------------------------------- #
# Running a build
# --------------------------------------------------------------------------- #
class Float(str):
    """A float as the report spells it: rounding must not hide a difference, and 1.0 is not 1."""

    __repr__ = str.__str__


@dataclass(frozen=True)
class Result:
    exit_code: int | None  # None when the time ran out
    error: str  # why there is no report to compare
    reports: dict[str, dict]  # by file name

    @property
    def crashed(self) -> bool:
        """Ended by the clock, by a signal, or by a panic, for which Rust exits with 101."""
        return self.exit_code is None or self.exit_code < 0 or self.exit_code == 101


def command(binary: str, feed: Path, out: Path, flags: str) -> list[str]:
    date = VALIDATION_DATE.isoformat()
    given = [binary, "-i", str(feed), "-o", str(out), "-d", date, "--skip_validator_update"]
    return given + shlex.split(flags)


def run_build(
    binary: str, feed: Path, out: Path, flags: str, threads: int, timeout: float
) -> Result:
    out.mkdir()
    env = dict(os.environ, RAYON_NUM_THREADS=str(threads))
    try:
        done = subprocess.run(
            command(binary, feed, out, flags), capture_output=True, env=env, timeout=timeout
        )
        exit_code, printed = done.returncode, done.stderr.decode(errors="replace")
    except subprocess.TimeoutExpired:
        exit_code, printed = None, ""
    reports = {}
    for path in sorted(out.iterdir()):
        if path.suffix != ".json":
            path.unlink()  # The HTML report shows what is in the JSON.
            continue
        try:
            reports[path.name] = json.loads(path.read_bytes(), parse_float=Float)
        except ValueError as error:
            return Result(exit_code, f"{path.name} is not JSON: {error}", {})
    error = "" if reports else printed.strip().rpartition("\n")[2]
    return Result(exit_code, error, reports)


# --------------------------------------------------------------------------- #
# Comparing two reports
# --------------------------------------------------------------------------- #

# What describes the run or the build and says nothing about the feed.
IGNORED_SUMMARY = {
    "canonicalBaseline",
    "memoryUsageRecords",
    "outputDirectory",
    "specRevision",
    "threads",
    "validatedAt",
    "validationTimeSeconds",
    "validatorVersion",
}

# Their rules walk a hash map, so the same build lists the notices in another order each time.
UNORDERED_CODES = {
    "duplicate_geography_id",
    "duplicate_trip",
    "inconsistent_route_type_for_block_id",
    "overlapping_frequency",
    "single_shape_point",
    "timeframe_overlap",
}


@dataclass(frozen=True)
class Difference:
    subject: str  # a notice code, or the part of the outcome that differs
    how: str
    details: str = ""


def compare_results(
    base: Result, new: Result, allowed: set[str],
    reordered: frozenset[str] = frozenset(), resolved: frozenset[str] = frozenset(),
) -> list[Difference]:
    differences = []
    for build, result in (("base", base), ("new", new)):
        if result.crashed:
            code = result.exit_code
            how = "timed out" if code is None else f"crashed with exit code {code}"
            differences.append(Difference(f"{build} build", how, result.error))
    if differences:
        return differences
    if (base.exit_code, base.error) != (new.exit_code, new.error):
        details = f"base: {base.exit_code} {base.error}\nnew:  {new.exit_code} {new.error}"
        differences.append(Difference("exit code", "differs", details))
    if list(base.reports) != list(new.reports):
        details = f"base: {' '.join(base.reports)}\nnew:  {' '.join(new.reports)}"
        differences.append(Difference("files", "not the same ones", details))
    for name, old in base.reports.items():
        now = new.reports.get(name, old)
        differences += compare_summaries(old.get("summary", {}), now.get("summary", {}))
        differences += compare_notices(old["notices"], now["notices"], allowed, reordered, resolved)
    return [difference for difference in differences if difference.subject not in allowed]


def changed_fields(base: dict, new: dict) -> str:
    """`repr` tells apart what `==` does not, such as 1 and 1.0."""
    lines = []
    for name in {**base, **new}:
        old, now = (repr(side[name]) if name in side else "nothing" for side in (base, new))
        if old != now:
            lines.append(f"{name}: base {old}, new {now}")
    return "\n".join(lines) or "the order of the fields"


def compare_summaries(base: dict, new: dict) -> list[Difference]:
    base, new = (
        {name: value for name, value in side.items() if name not in IGNORED_SUMMARY}
        for side in (base, new)
    )
    if repr(base) == repr(new):
        return []
    return [Difference("summary", "differs", changed_fields(base, new))]


def compare_notices(
    base: list[dict], new: list[dict], allowed: set[str],
    reordered: frozenset[str] = frozenset(), resolved: frozenset[str] = frozenset(),
) -> list[Difference]:
    base, new = (
        {
            (group["code"], group["severity"]): group
            for group in groups
            if group["code"] not in allowed
        }
        for groups in (base, new)
    )
    # A resolved panic must disappear. A new panic or one in a different
    # validator is still a failure, even if the totals happen to match.
    panic = ("runtime_exception_in_validator_error", "ERROR")
    if resolved and panic in base:
        group = base[panic]
        errors = group["sampleNotices"]
        if len(errors) == group["totalNotices"] and all(
            e.get("exception") == "panic" and e.get("validator") in resolved for e in errors
        ):
            del base[panic]
    differences = []
    for key in sorted({*base, *new}):
        code, severity = key
        if key not in base or key not in new:
            build, group = ("base", base[key]) if key in base else ("new", new[key])
            first = group["sampleNotices"][:1]
            details = f"{severity}, {group['totalNotices']} in total, first: {first!r}"
            differences.append(Difference(code, f"only the {build} build reports it", details))
            continue
        total, new_total = base[key]["totalNotices"], new[key]["totalNotices"]
        old, now = (samples(side[key]) for side in (base, new))
        if code in reordered and total == new_total and len(old) == len(now):
            # As for UNORDERED_CODES, two prefixes of different permutations
            # can be disjoint when samples are capped.
            if len(old) == 1000 < total or sorted(map(repr, old)) == sorted(map(repr, now)):
                continue
        if total == new_total and repr(old) == repr(now):
            continue
        how = "other totals" if total != new_total else "other samples"
        if total == new_total and sorted(map(repr, old)) == sorted(map(repr, now)):
            how = "another order"
        details = f"{severity}, base {total} in total, new {new_total}"
        for number, (left, right) in enumerate(itertools.zip_longest(old, now, fillvalue={})):
            if repr(left) != repr(right):
                details += f"\nfirst difference in sample {number}: {left or right!r}"
                details += "\n" + changed_fields(left, right)
                break
        differences.append(Difference(code, how, details))
    if not differences and list(base) != list(new):
        differences.append(Difference("notices", "another order of the codes"))
    return differences


def samples(group: dict) -> list[dict]:
    """The notices of a group as far as they can be compared."""
    notices = group["sampleNotices"]
    if group["code"] not in UNORDERED_CODES:
        return notices
    # Which ones a list that was cut short still holds depends on the order as well.
    return sorted(notices, key=repr) if len(notices) == group["totalNotices"] else []


# --------------------------------------------------------------------------- #
# Many feeds
# --------------------------------------------------------------------------- #
KEEP = 5  # feeds to keep for each code or other subject that differs


@dataclass(frozen=True)
class Outcome:
    name: str
    folder: Path
    flags: str
    reports: int  # how many files the base build wrote
    codes: set[str]  # what it reported
    differences: list[Difference]
    used_reference: bool = False


def has_ambiguous_input(args: argparse.Namespace, name: str) -> bool:
    """Only generated inputs with a BOM or a duplicate member need a loader reference."""
    if args.command == "compare" or (args.command == "archives" and args.feeds):
        return False
    if args.command == "archives" and Dice(f"{name} as archives").pick(DAMAGES) == "twice":
        return True
    return any(data.startswith(b"\xef\xbb\xbf") for data in Feed(name).files().values())


def make_feed(args: argparse.Namespace, name: str, folder: Path) -> Path:
    """Writes the random feed or the damaged archive of this name and returns its path."""
    dice = Dice(f"{name} as {args.command}")  # The feed itself must not depend on these throws.
    archive = folder / "feed.zip"
    if args.command == "archives":
        files = read_feed(dice.pick(args.feeds)) if args.feeds else Feed(name).files()
        write_damaged_archive(dice, files, archive)
        return archive
    files = Feed(name).files()
    # Names that differ in nothing but their case are one file on some machines.
    if dice.chance(0.1) and len({file.lower() for file in files}) == len(files):
        for file, data in files.items():
            path = folder / "feed" / file
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        return folder / "feed"
    write_archive(files, archive)
    return archive


def check(args: argparse.Namespace, number: int) -> Outcome:
    """Runs both builds on feed `number` of the run. Its folder stays if they disagree."""
    flags = args.flags[number % len(args.flags)]
    new_threads = NEW_THREADS[number // len(args.flags) % len(NEW_THREADS)]
    if args.command == "compare":
        feed = args.feeds[number // len(args.flags)]
        name = f"{number}-{feed.stem}"
    else:
        name = f"{args.command}-{args.seed}-{number}"
    folder = args.out / name
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir(parents=True)
    if args.command != "compare":
        feed = make_feed(args, name, folder)

    runs = [("base", args.base, BASE_THREADS), ("new", args.new, new_threads)]
    base, new = (
        run_build(binary, feed, folder / build, flags, threads, args.timeout)
        for build, binary, threads in runs
    )
    differences = compare_results(base, new, args.allow, args.reordered, args.resolved)
    used_reference = False
    if (
        differences
        and args.loader_reference
        and not base.crashed
        and not new.crashed
        and has_ambiguous_input(args, name)
    ):
        # Repacking a damaged archive can change whether it is readable. Use
        # the very same bytes with just the declared loader patches on base.
        runs.append(("loader", args.loader_reference, BASE_THREADS))
        reference = run_build(
            args.loader_reference, feed, folder / "loader", flags, BASE_THREADS, args.timeout
        )
        differences = compare_results(reference, new, args.allow, args.reordered, args.resolved)
        used_reference = True
    if differences:
        text = [describe(difference) for difference in differences] + ["To run the builds again:"]
        for build, binary, threads in runs:
            again = shlex.join(command(binary, feed, folder / build, flags))
            text.append(f"RAYON_NUM_THREADS={threads} {again}")
        (folder / "difference.txt").write_text("\n\n".join(text) + "\n", encoding="utf-8")
    else:
        shutil.rmtree(folder)
    codes = {group["code"] for report in base.reports.values() for group in report["notices"]}
    return Outcome(name, folder, flags, len(base.reports), codes, differences, used_reference)


def describe(difference: Difference) -> str:
    text = f"{difference.subject}: {difference.how}"
    return text + "".join(f"\n    {line}" for line in difference.details.splitlines())


def outcomes(args: argparse.Namespace, numbers) -> Iterator[Outcome]:
    """Checks the feeds side by side until there are no more or the time is up."""
    stop = None if args.seconds is None else time.monotonic() + args.seconds
    numbers = iter(numbers)
    with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
        running = set()
        while True:
            while len(running) < 2 * args.workers and (stop is None or time.monotonic() < stop):
                number = next(numbers, None)
                if number is None:
                    break
                running.add(pool.submit(check, args, number))
            if not running:
                return
            done, running = concurrent.futures.wait(
                running, return_when=concurrent.futures.FIRST_COMPLETED
            )
            for future in done:
                yield future.result()


def run(args: argparse.Namespace) -> int:
    if filecmp.cmp(args.base, args.new, shallow=False):
        print("note: both builds are the same file")
    if args.command == "compare":
        args.count = len(args.feeds) * len(args.flags)
    if args.count is not None:
        args.seconds = None
    numbers = itertools.count() if args.count is None else range(args.count)

    started = time.monotonic()
    runs, reports, failures, codes = 0, 0, 0, Counter()
    references = 0
    differing: dict[str, list[tuple[str, Outcome]]] = {}
    for outcome in outcomes(args, numbers):
        runs += 1
        reports += outcome.reports
        codes.update(outcome.codes)
        references += outcome.used_reference
        failures += bool(outcome.differences)
        keep = False
        for difference in outcome.differences:
            seen = differing.setdefault(difference.subject, [])
            if not seen:
                print(f"after {time.monotonic() - started:.1f} s, {outcome.name} {outcome.flags}")
                print("  " + describe(difference).replace("\n", "\n  "), flush=True)
            keep |= len(seen) < KEEP
            seen.append((difference.how, outcome))
        if outcome.differences and not keep:
            shutil.rmtree(outcome.folder)

    if references:
        print(f"{references} inputs also checked with the declared loader changes on base")
    print(f"{runs} runs in {time.monotonic() - started:.0f} s, {failures} with a difference")
    for subject, seen in sorted(differing.items(), key=lambda item: -len(item[1])):
        hows = Counter(how for how, _ in seen).most_common()
        print(f"  {subject}: " + ", ".join(f"{how} ({count})" for how, count in hows))
        for _, outcome in seen[:KEEP]:
            print(f"    {outcome.folder}")
    if args.codes:
        print_codes(codes)
    if failures:
        return 1
    if not reports:  # Two builds that refuse to work agree as well.
        raise RuntimeError("no report was written, so nothing was compared")
    return 0


def print_codes(codes: Counter) -> None:
    rules = RULES_MD.read_text(encoding="utf-8")
    documented = re.findall(r"^- `([a-z0-9_]+)`$", rules, re.MULTILINE)
    print("Runs in which the base build reported a code:")
    for code, count in codes.most_common():
        print(f"  {count:6} {code}")
    never = [code for code in documented if code not in codes]
    print(f"{len(documented) - len(never)} of {len(documented)} documented codes occurred. Never:")
    print("  " + " ".join(never))


# --------------------------------------------------------------------------- #
# Command line
# --------------------------------------------------------------------------- #
def notice_code(text: str) -> str:
    if not re.fullmatch(r"[a-z0-9_]+", text):
        raise argparse.ArgumentTypeError("not a notice code")
    return text


def declared_codes(text: str, label: str = "report-changes") -> set[str]:
    """The codes in the lines `Report-changes: code_a, code_b` of the text of a pull request.

    Anybody can write that text, so only what looks like a code is taken from it, and the rest is
    not even repeated.
    """
    codes = set()
    for line in re.findall(rf"^{label}:(.*)$", text, re.IGNORECASE | re.MULTILINE):
        for word in line.split(","):
            word = word.strip(" \t\r`")
            if re.fullmatch(r"[a-z0-9_]+", word):
                codes.add(word)
            else:
                print("note: something that is not a notice code was left out of Report-changes")
    return codes


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--loader-reference", help="base CLI with only the BOM and duplicate-member fixes")
    common.add_argument("--base", required=True, help="the build to compare with")
    common.add_argument("--new", required=True, help="the build under test")
    common.add_argument(
        "--flags",
        action="append",
        help="validator flags, as in --flags='--thorough'. Repeat it for several sets, which the "
        f"feeds take in turn. Default: {DEFAULT_FLAGS}",
    )
    common.add_argument(
        "--allow",
        action="append",
        type=notice_code,
        default=[],
        metavar="CODE",
        help="a notice code that may differ, or `summary` for the summary of the report",
    )
    common.add_argument(
        "--allow-declared",
        metavar="VARIABLE",
        help="also allow the codes that the text in this environment variable declares in a line "
        "`Report-changes: code_a, code_b`",
    )
    common.add_argument(
        "--workers",
        type=int,
        default=os.cpu_count() or 1,
        help="how many feeds to check at a time. Default: one for each processor",
    )
    common.add_argument(
        "--timeout",
        type=float,
        default=60,
        help="seconds after which a run of a build counts as failed. Default: %(default)s",
    )
    common.add_argument(
        "--out",
        type=Path,
        default=DEFAULT_OUT,
        help="folder for the feeds that differ, each with both reports and a text on what differs",
    )
    common.add_argument(
        "--codes", action="store_true", help="show how often each notice code occurred"
    )
    made = argparse.ArgumentParser(add_help=False)
    made.add_argument(
        "--seed", type=int, default=1, help="another seed gives other feeds. Default: %(default)s"
    )
    made.add_argument(
        "--seconds", type=float, default=60, help="how long to go on. Default: %(default)s"
    )
    made.add_argument("--count", type=int, help="number of feeds, instead of --seconds")

    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("feeds", parents=[common, made], help="random feeds")
    archives = commands.add_parser(
        "archives", parents=[common, made], help="archives with a damaged or repeated member"
    )
    archives.add_argument(
        "feeds", nargs="*", type=Path, help="feeds to pack and damage. Default: random feeds"
    )
    compare = commands.add_parser("compare", parents=[common], help="the given feeds")
    compare.add_argument(
        "feeds", nargs="+", type=Path, help="archives, feed folders, or folders that hold them"
    )

    args = parser.parse_args(argv)
    args.flags = args.flags or DEFAULT_FLAGS
    args.allow = set(args.allow)
    text = os.environ.get(args.allow_declared, "") if args.allow_declared else ""
    args.allow |= declared_codes(text)
    args.reordered = frozenset(declared_codes(text, "report-order-changes"))
    args.resolved = frozenset(declared_codes(text, "report-resolved-panics"))
    if args.reordered:
        print("sample permutations allowed:", ", ".join(sorted(args.reordered)))
    if args.allow:
        print("allowed to differ:", ", ".join(sorted(args.allow)))
    try:
        if args.command != "feeds" and args.feeds:
            args.feeds = find_feeds(args.feeds, readable=args.command == "archives")
        return run(args)
    except Exception:  # Python would exit with 1, which stands for a difference here.
        traceback.print_exc()
        return 2


if __name__ == "__main__":
    sys.exit(main())
