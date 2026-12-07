from __future__ import annotations

from bento.adapters import upload_meter
from bento.adapters.upload_meter import UploadMeter


def test_meter_sums_uploads_in_flight_and_forgets_finished_ones() -> None:
    base = upload_meter.sending_bytes()
    first, second = upload_meter.start(), upload_meter.start()
    upload_meter.add(first, 100)
    upload_meter.add(second, 50)
    upload_meter.add(second, -5)  # ignored
    assert upload_meter.sending_bytes() == base + 150
    upload_meter.finish(first)
    upload_meter.add(first, 999)  # late progress of a finished upload
    assert upload_meter.sending_bytes() == base + 50
    upload_meter.finish(second)
    assert upload_meter.sending_bytes() == base


def test_speed_is_unknown_until_this_process_uploads() -> None:
    assert UploadMeter().bytes_per_second(now=100.0) is None


def test_speed_averages_a_fresh_burst_over_its_own_age_then_the_window() -> None:
    meter = UploadMeter()
    token = meter.start(now=100.0)
    meter.add(token, 1_000_000, now=100.5)
    meter.add(token, 1_000_000, now=102.0)
    assert meter.bytes_per_second(now=102.0) == 1_000_000  # 2 MB in the 2 s since the burst began
    for second in range(103, 113):
        meter.add(token, 500_000, now=float(second))
    # The first two samples fell out of the 10 s window: ten 0.5 MB parts over 10 s.
    assert meter.bytes_per_second(now=112.6) == 500_000


def test_speed_drops_to_zero_when_nothing_moves() -> None:
    meter = UploadMeter()
    token = meter.start(now=0.0)
    meter.add(token, 4096, now=1.0)
    meter.finish(token)
    assert meter.bytes_per_second(now=5.0) == 4096 // 5
    assert meter.bytes_per_second(now=30.0) == 0
    meter.add(token, 999, now=31.0)  # late progress of a finished upload is not speed
    assert meter.bytes_per_second(now=31.0) == 0
