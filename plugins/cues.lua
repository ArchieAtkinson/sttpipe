local vb = require("sttpipe")

local config = vb.config

local SAMPLE_RATE = 44100
local DEFAULT_TONES = {
  prose = { 660, 90 },
  comment = { 520, 90 },
  thought = { 440, 120 },
  marker = { 880, 60 },
  paragraph = { 740, 100 },
  error = { 220, 220 },
}

local DEFAULT_TAG_CUES = {
  prose = "prose",
  comment = "comment",
  thought = "thought",
}

local DEFAULT_COMMAND_CUES = {
  marker = "marker",
  ["end-paragraph"] = "paragraph",
}

local DEFAULT_EVENT_CUES = {
  error = "error",
  command_error = "error",
}

local function copy_table(source)
  local copy = {}
  for key, value in pairs(source) do
    copy[key] = value
  end
  return copy
end

local function merge_into(target, extra)
  if extra ~= nil then
    for key, value in pairs(extra) do
      target[key] = value
    end
  end
end

local function parse_tones(raw, label)
  if raw == nil then
    return nil
  end
  if type(raw) ~= "table" then
    error(label .. " must be a table", 0)
  end
  local parsed = {}
  for name, spec in pairs(raw) do
    if type(name) ~= "string" or name == "" then
      error(label .. " keys must be non-empty strings", 0)
    end
    if type(spec) ~= "table" then
      error(label .. "." .. name .. " must be a table", 0)
    end
    for key in pairs(spec) do
      if key ~= "freq" and key ~= "duration_ms" then
        error(
          "unknown " .. label .. "." .. name .. " key: " .. tostring(key),
          0
        )
      end
    end
    local freq = spec.freq
    local duration = spec.duration_ms
    if type(freq) ~= "number" or freq <= 0 then
      error(label .. "." .. name .. ".freq must be a positive number", 0)
    end
    if type(duration) ~= "number" or duration <= 0 then
      error(label .. "." .. name .. ".duration_ms must be a positive number", 0)
    end
    parsed[name] = { freq, duration }
  end
  return parsed
end

local function parse_triggers(raw, label, tones)
  if raw == nil then
    return nil
  end
  if type(raw) ~= "table" then
    error(label .. " must be a table", 0)
  end
  local parsed = {}
  for name, tone in pairs(raw) do
    if type(name) ~= "string" or name == "" then
      error(label .. " keys must be non-empty strings", 0)
    end
    if type(tone) ~= "string" or tone == "" then
      error(label .. "." .. name .. " must be a tone name", 0)
    end
    if tones[tone] == nil then
      error(
        label .. "." .. name .. " references unknown cue tone: " .. tone,
        0
      )
    end
    parsed[name] = tone
  end
  return parsed
end

local function settings_from_config(cfg)
  local tones = copy_table(DEFAULT_TONES)
  local tag_cues = copy_table(DEFAULT_TAG_CUES)
  local command_cues = copy_table(DEFAULT_COMMAND_CUES)
  local event_cues = copy_table(DEFAULT_EVENT_CUES)
  local plugin_config = cfg and cfg.plugin_config
  if plugin_config ~= nil then
    local cue_config = plugin_config.cues
    if cue_config ~= nil then
      if type(cue_config) ~= "table" then
        error("plugin_config.cues must be a table", 0)
      end
      for key in pairs(cue_config) do
        if
          key ~= "tones"
          and key ~= "tag_cues"
          and key ~= "command_cues"
          and key ~= "event_cues"
        then
          error("unknown plugin_config.cues key: " .. tostring(key), 0)
        end
      end
      merge_into(tones, parse_tones(cue_config.tones, "plugin_config.cues.tones"))
      merge_into(
        tag_cues,
        parse_triggers(cue_config.tag_cues, "plugin_config.cues.tag_cues", tones)
      )
      merge_into(
        command_cues,
        parse_triggers(
          cue_config.command_cues,
          "plugin_config.cues.command_cues",
          tones
        )
      )
      merge_into(
        event_cues,
        parse_triggers(
          cue_config.event_cues,
          "plugin_config.cues.event_cues",
          tones
        )
      )
    end
  end
  return {
    tones = tones,
    tag_cues = tag_cues,
    command_cues = command_cues,
    event_cues = event_cues,
  }
end

local configured_ok, configured = pcall(settings_from_config, config)
if not configured_ok or configured == nil then
  configured = {
    tones = DEFAULT_TONES,
    tag_cues = DEFAULT_TAG_CUES,
    command_cues = DEFAULT_COMMAND_CUES,
    event_cues = DEFAULT_EVENT_CUES,
  }
end
local tones = configured.tones
local tag_cues = configured.tag_cues
local command_cues = configured.command_cues
local event_cues = configured.event_cues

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

local function play(tone)
  local spec = tones[tone]
  if spec == nil then
    return
  end
  local path = cue_dir .. "/" .. tone .. ".wav"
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
    if type(tag) == "string" and tag_cues[tag] ~= nil then
      play(tag_cues[tag])
    end
    return
  end
  if kind == "tag" then
    local name = event.data and event.data.name
    if state ~= "idle" and type(name) == "string" and tag_cues[name] ~= nil then
      play(tag_cues[name])
    end
    return
  end
  local tone = event_cues[kind]
  if tone ~= nil then
    play(tone)
  end
end

local function on_command(name, args)
  if name == "cue" then
    local tone = args and args.name
    if type(tone) == "string" and tones[tone] ~= nil then
      play(tone)
    end
    return true
  end
  local tone = command_cues[name]
  if tone == nil then
    return false
  end
  play(tone)
  return true
end

local function validate(cfg)
  settings_from_config(cfg)
end

return {
  validate = validate,
  on_event = on_event,
  on_command = on_command,
}
