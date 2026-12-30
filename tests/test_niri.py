from voice_bridge.niri import parse_niri_binds, read_niri_binds

CONFIG = '''
binds {
    // Mod+Alt+X { spawn "voice-bridge" "marker"; }
    Mod+Alt+V { spawn "/home/archie/empty/.venv/bin/voice-bridge" "session-toggle"; }
    Mod+Alt+1 { spawn "voice-bridge" "tag" "prose"; }
    Mod+Alt+2 repeat=false {
        spawn "/home/archie/empty/.venv/bin/voice-bridge" "tag" "comment";
    }
    Mod+Alt+3 { spawn "sh" "-c" "echo voice-bridge marker"; }
    Mod+Alt+Return { spawn "/home/archie/empty/.venv/bin/voice-bridge" "end-paragraph"; }
    Mod+Alt+M { spawn-sh "cd /home/archie/empty && .venv/bin/voice-bridge marker"; }
    Mod+Alt+C { spawn "sh" "-c" "cd /home/archie/empty && .venv/bin/voice-bridge tag comment"; }
    Mod+Alt+T hotkey-overlay-title="Thought" {
        spawn "voice-bridge" "tag" "thought";
    }
    Mod+Alt+Z { focus-column-left; }
}
'''


def test_parse_voice_bridge_binds_in_config_order():
    assert parse_niri_binds(CONFIG) == (
        ("Mod+Alt+V", "talk"),
        ("Mod+Alt+1", "prose"),
        ("Mod+Alt+2", "comment"),
        ("Mod+Alt+Return", "paragraph"),
        ("Mod+Alt+M", "marker"),
        ("Mod+Alt+C", "comment"),
        ("Mod+Alt+T", "thought"),
    )


def test_later_bind_for_same_key_wins():
    text = '''
    binds {
        Mod+Alt+1 { spawn "voice-bridge" "tag" "prose"; }
        Mod+Alt+1 { spawn "voice-bridge" "marker"; }
    }
    '''
    assert parse_niri_binds(text) == (("Mod+Alt+1", "marker"),)


def test_binds_outside_binds_block_or_with_other_commands_are_ignored():
    text = '''
    layout { gaps 8; }
    Mod+Alt+1 { spawn "voice-bridge" "marker"; }
    binds {
        Mod+Alt+Q { spawn "voice-bridge" "serve" "--overlay"; }
        Mod+Alt+W { spawn "alacritty"; }
    }
    '''
    assert parse_niri_binds(text) == ()


def test_read_niri_binds_follows_relative_and_optional_includes(tmp_path):
    (tmp_path / "binds.kdl").write_text(
        'binds {\n    Mod+Alt+M { spawn "voice-bridge" "marker"; }\n}\n',
        encoding="utf-8",
    )
    main = tmp_path / "config.kdl"
    main.write_text(
        'binds {\n    Mod+Alt+1 { spawn "voice-bridge" "tag" "prose"; }\n}\n'
        'include "binds.kdl"\n'
        'include optional=true "missing.kdl"\n',
        encoding="utf-8",
    )
    assert read_niri_binds(main) == (("Mod+Alt+1", "prose"), ("Mod+Alt+M", "marker"))


def test_missing_niri_config_returns_empty(tmp_path):
    assert read_niri_binds(tmp_path / "missing.kdl") == ()
