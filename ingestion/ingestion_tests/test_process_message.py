"""process_message: which live frames reach the pipeline."""

import fastf1_client


class FakePipeline:
    def __init__(self):
        self.frames = []

    def frame(self, topic, payload, timestamp=None):
        self.frames.append((topic, payload, timestamp))


def test_position_frames_reach_the_pipeline(monkeypatch):
    # Regression: .z frames used to be decompressed for a debug log and then
    # dropped, so the live track map never got car positions.
    pipeline = FakePipeline()
    monkeypatch.setattr(fastf1_client, "pipeline", pipeline)

    fastf1_client.process_message(["Position.z", "b64data", "2026-11-20T00:52:07.715Z"])

    assert pipeline.frames == [("Position.z", "b64data", "2026-11-20T00:52:07.715Z")]


def test_unused_compressed_topics_are_skipped(monkeypatch):
    pipeline = FakePipeline()
    monkeypatch.setattr(fastf1_client, "pipeline", pipeline)

    fastf1_client.process_message(["CarData.z", "b64data", "2026-11-20T00:52:07.715Z"])

    assert pipeline.frames == []
