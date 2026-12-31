local vb = require("voice_bridge")

local config = vb.config

local SAMPLE_RATE = 44100
local TONE_SPECS = {
  prose = { 660, 90 },
  comment = { 520, 90 },
  thought = { 440, 120 },
  marker = { 880, 60 },
  paragraph = { 740, 100 },
  error = { 220, 220 },
}

local function parse_tag_cues(raw, label)
  if raw == nil then
    return nil
  end
  if type(raw) ~= "table" then
    error(label .. ".tag_cues must be a table", 0)
  end
  local parsed = {}
  for name, spec in pairs(raw) do
    if type(name) ~= "string" or name == "" then
      error(label .. ".tag_cues keys must be non-empty strings", 0)
    end
    if type(spec) ~= "table" then
      error(label .. ".tag_cues." .. name .. " must be a table", 0)
    end
    for key in pairs(spec) do
      if key ~= "freq" and key ~= "duration_ms" then
        error(
          "unknown "
            .. label
            .. ".tag_cues."
            .. name
            .. " key: "
            .. tostring(key),
          0
        )
      end
    end
    local freq = spec.freq
    local duration = spec.duration_ms
    if type(freq) ~= "number" or freq <= 0 then
      error(label .. ".tag_cues." .. name .. ".freq must be a positive number", 0)
    end
    if type(duration) ~= "number" or duration <= 0 then
      error(
        label
          .. ".tag_cues."
          .. name
          .. ".duration_ms must be a positive number",
        0
      )
    end
    parsed[name] = { freq, duration }
  end
  return parsed
end

local function settings_from_config(cfg)
  local cues = nil
  local plugin_config = cfg and cfg.plugin_config
  if plugin_config ~= nil then
    local cue_config = plugin_config.cues
    if cue_config ~= nil then
      if type(cue_config) ~= "table" then
        error("plugin_config.cues must be a table", 0)
      end
      for key in pairs(cue_config) do
        if key ~= "tag_cues" then
          error("unknown plugin_config.cues key: " .. tostring(key), 0)
        end
      end
      cues = parse_tag_cues(cue_config.tag_cues, "plugin_config.cues")
    end
  end
  return cues
end

local configured_ok, configured = pcall(settings_from_config, config)
if configured_ok and configured ~= nil then
  for name, spec in pairs(configured) do
    TONE_SPECS[name] = spec
  end
end

local function read_player_cmd()
  local result = {}
  local raw = config.player_cmd
  if type(raw) == "table" then
    local index = 1
    while true do
      local item = raw[index]
      if item == nil then
        break
      end
      result[#result + 1] = tostring(item)
      index = index + 1
    end
  end
  if #result == 0 then
    result[1] = "pw-play"
  end
  return result
end

local player_cmd = read_player_cmd()
local cue_dir = config.cue_dir
if type(cue_dir) ~= "string" or cue_dir == "" then
  cue_dir = vb.paths.state_dir .. "/cues"
end

local function u16(value)
  return string.char(value & 0xFF, (value >> 8) & 0xFF)
end

local function u32(value)
  return string.char(
    value & 0xFF,
    (value >> 8) & 0xFF,
    (value >> 16) & 0xFF,
    (value >> 24) & 0xFF
  )
end

local function wav_bytes(freq_hz, duration_ms)
  local frames = SAMPLE_RATE * duration_ms // 1000
  local amplitude = math.floor(0.2 * 32767)
  local step = 2.0 * math.pi * freq_hz / SAMPLE_RATE
  local samples = {}
  for i = 0, frames - 1 do
    local raw = amplitude * math.sin(step * i)
    local sample
    if raw >= 0 then
      sample = math.floor(raw)
    else
      sample = math.ceil(raw)
    end
    if sample < 0 then
      sample = sample + 65536
    end
    samples[#samples + 1] = string.char(sample & 0xFF, (sample >> 8) & 0xFF)
  end
  local pcm = table.concat(samples)
  local data_size = #pcm
  local header = "RIFF"
    .. u32(36 + data_size)
    .. "WAVE"
    .. "fmt "
    .. u32(16)
    .. u16(1)
    .. u16(1)
    .. u32(SAMPLE_RATE)
    .. u32(SAMPLE_RATE * 2)
    .. u16(2)
    .. u16(16)
    .. "data"
    .. u32(data_size)
  return header .. pcm
end

local function file_exists(path)
  local file = io.open(path, "rb")
  if file ~= nil then
    file:close()
    return true
  end
  return false
end

local function write_file(path, content)
  local file = io.open(path, "wb")
  if file == nil then
    pcall(vb.run, { "mkdir", "-p", cue_dir })
    file = io.open(path, "wb")
  end
  if file == nil then
    return false
  end
  local ok = file:write(content)
  file:close()
  return ok ~= nil
end

local function play(cue)
  local spec = TONE_SPECS[cue]
  if spec == nil then
    return
  end
  local path = cue_dir .. "/" .. cue .. ".wav"
  if not file_exists(path) then
    write_file(path, wav_bytes(spec[1], spec[2]))
  end
  local argv = {}
  for _, arg in ipairs(player_cmd) do
    argv[#argv + 1] = arg
  end
  argv[#argv + 1] = path
  pcall(vb.spawn, argv, {})
end

local state = "idle"

local function on_event(event)
  if type(event.state) == "string" then
    state = event.state
  end
  local kind = event.event
  if kind == "session_start" then
    local tag = event.tag
    if tag == nil and event.data ~= nil then
      tag = event.data.tag
    end
    if tag == "prose" or tag == "comment" or tag == "thought" then
      play(tag)
    end
  elseif kind == "tag" then
    local name = event.data and event.data.name
    if state ~= "idle" and type(name) == "string" and TONE_SPECS[name] ~= nil then
      play(name)
    end
  elseif kind == "error" then
    play("error")
  end
end

local function on_command(name, _args)
  if name == "marker" then
    play("marker")
    return true
  end
  if name == "end-paragraph" then
    if state ~= "idle" then
      play("paragraph")
    end
    return true
  end
  return false
end

local function validate(cfg)
  settings_from_config(cfg)
end

return {
  commands = { "marker", "end-paragraph" },
  validate = validate,
  on_event = on_event,
  on_command = on_command,
}
