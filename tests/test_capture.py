from voice_bridge.capture import AudioFrame, PwRecordCapture, frame_samples


def test_pw_record_command_is_16k_mono_f32_raw():
    capture = PwRecordCapture(binary="pw-record", target="alsa_input.mic", chunk_ms=80)
    assert capture.command() == [
        "pw-record",
        "--raw",
        "--format",
        "f32",
        "--rate",
        "16000",
        "--channels",
        "1",
        "--latency",
        "20ms",
        "--target",
        "alsa_input.mic",
        "-",
    ]


def test_frame_samples_slices_on_sample_boundaries():
    pcm = b"".join(bytes([i]) * 4 for i in range(10))
    frame = AudioFrame(100, pcm)
    assert frame.num_samples == 10
    assert frame.end_sample == 110
    assert frame_samples(frame, 102, 106) == pcm[8:24]
    assert frame_samples(frame, 0, 105) == pcm[:20]
