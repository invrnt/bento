from __future__ import annotations

from bento.adapters import upload_meter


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
