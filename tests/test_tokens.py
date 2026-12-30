from voice_bridge.plugin_api import SttToken
from voice_bridge.tokens import TokenBuilder, split_delta


def test_split_delta_keeps_whitespace_with_words():
    assert split_delta("Hello world") == ["Hello ", "world"]
    assert split_delta(" leading") == [" leading"]
    assert split_delta("  ") == ["  "]


def test_token_times_use_stt_token_rows():
    builder = TokenBuilder(segment=2, tag="thought", start_sample=16000)
    tokens = builder.feed(
        "Hello world",
        [SttToken("Hello", 0, 400), SttToken("world", 400, 800)],
        audio_end_sample=30000,
    )
    assert [(t.text, t.t0_sample, t.t1_sample) for t in tokens] == [
        ("Hello ", 16000, 22400),
        ("world", 22400, 28800),
    ]
    assert all(t.segment == 2 and t.tag == "thought" for t in tokens)


def test_token_times_fall_back_to_audio_bounds_without_timings():
    builder = TokenBuilder(segment=0, tag="prose", start_sample=8000)
    tokens = builder.feed("Hello", [SttToken("Hello")], audio_end_sample=16000)
    assert [(t.t0_sample, t.t1_sample) for t in tokens] == [(8000, 16000)]


def test_token_times_fall_back_when_rows_do_not_match_text():
    builder = TokenBuilder(segment=0, tag="prose", start_sample=0)
    tokens = builder.feed("Hello", [SttToken("unrelated", 0, 100)], audio_end_sample=3200)
    assert [(t.t0_sample, t.t1_sample) for t in tokens] == [(0, 3200)]


def test_token_times_align_across_cumulative_snapshot_feeds():
    builder = TokenBuilder(segment=0, tag="prose", start_sample=0)
    snapshot = [SttToken("Hello ", 0, 200), SttToken("world", 200, 400)]
    first = builder.feed("Hello ", snapshot, audio_end_sample=8000)
    second = builder.feed("world", snapshot, audio_end_sample=16000)
    assert [(t.text, t.t0_sample, t.t1_sample) for t in first] == [
        ("Hello ", 0, 3200)
    ]
    assert [(t.text, t.t0_sample, t.t1_sample) for t in second] == [
        ("world", 3200, 6400)
    ]


def test_repeated_words_match_successive_rows():
    builder = TokenBuilder(segment=0, tag="prose", start_sample=0)
    tokens = builder.feed(
        "go go",
        [SttToken("go ", 0, 100), SttToken("go", 100, 200)],
        audio_end_sample=16000,
    )
    assert [(t.text, t.t0_sample, t.t1_sample) for t in tokens] == [
        ("go ", 0, 1600),
        ("go", 1600, 3200),
    ]


def test_tentative_rows_in_snapshot_do_not_shift_committed_times():
    builder = TokenBuilder(segment=0, tag="prose", start_sample=0)
    tokens = builder.feed(
        "Hello",
        [SttToken("Hello", 0, 100), SttToken(" there", 100, 200)],
        audio_end_sample=16000,
    )
    assert [(t.text, t.t0_sample, t.t1_sample) for t in tokens] == [
        ("Hello", 0, 1600)
    ]


def test_repeated_committed_word_uses_first_snapshot_row():
    builder = TokenBuilder(segment=0, tag="prose", start_sample=0)
    tokens = builder.feed(
        "go",
        [SttToken("go", 0, 100), SttToken(" go", 100, 200)],
        audio_end_sample=16000,
    )
    assert [(t.text, t.t0_sample, t.t1_sample) for t in tokens] == [("go", 0, 1600)]


def test_missing_token_rows_fall_back_to_audio_bounds():
    builder = TokenBuilder(segment=0, tag="prose", start_sample=0)
    tokens = builder.feed("Hello", [], audio_end_sample=3200)
    assert [(t.text, t.t0_sample, t.t1_sample) for t in tokens] == [
        ("Hello", 0, 3200)
    ]
