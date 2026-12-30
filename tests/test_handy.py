from voice_bridge.handy import HandyClient


def test_toggle_and_cancel():
    calls = []
    handy = HandyClient(binary="handy", run=lambda argv, check: calls.append(argv))
    handy.start()
    handy.stop()
    handy.cancel()
    assert calls == [["handy", "--toggle-transcription"], ["handy", "--toggle-transcription"], ["handy", "--cancel"]]
