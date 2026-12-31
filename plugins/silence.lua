local vb = require("voice_bridge")

local config = vb.config

local DEFAULT_THRESHOLD = 0.05
local DEFAULT_TICK_MS = 250
local ALLOWED_KEYS = {
  threshold = true,
  tick_ms = true,
}

local function parse_settings(cfg)
  local raw = nil
  local plugin_config = cfg and cfg.plugin_config
  if plugin_config ~= nil then
    if type(plugin_config) ~= "table" then
      error("plugin_config must be a table", 0)
    end
    raw = plugin_config.silence
  end
  if raw == nil then
    raw = {}
  end
  if type(raw) ~= "table" then
    error("plugin_config.silence must be a table", 0)
  end
  for key in pairs(raw) do
    if not ALLOWED_KEYS[key] then
      error("unknown plugin_config.silence key: " .. tostring(key), 0)
    end
  end

  local threshold = raw.threshold
  if threshold == nil then
    threshold = DEFAULT_THRESHOLD
  end
  if
    type(threshold) ~= "number"
    or threshold ~= threshold
    or threshold <= 0
    or threshold > 1
  then
    error(
      "plugin_config.silence.threshold must be a number between 0 and 1",
      0
    )
  end

  local tick_ms = raw.tick_ms
  if tick_ms == nil then
    tick_ms = DEFAULT_TICK_MS
  end
  if
    type(tick_ms) ~= "number"
    or math.type(tick_ms) ~= "integer"
    or tick_ms <= 0
  then
    error("plugin_config.silence.tick_ms must be a positive integer", 0)
  end

  return {
    threshold = threshold,
    tick_ms = tick_ms,
    tick_samples = tick_ms * 16,
  }
end

local parsed_ok, settings = pcall(parse_settings, config)
if not parsed_ok then
  settings = parse_settings({})
end

local active = false
local last_sample = 0
local silent_start = nil
local next_tick_sample = 0
local speaking = nil
local light_level = 0
local light_floor = nil
local speak_on_ms = 0
local speak_off_ms = 0

local function set_speaking(on)
  if speaking ~= on then
    vb.display("speaking", { type = "light", on = on })
    speaking = on
  end
end

local function clear_speaking()
  if speaking ~= nil then
    vb.display("speaking", nil)
    speaking = nil
  end
end

local function reset()
  active = false
  last_sample = 0
  silent_start = nil
  next_tick_sample = 0
  light_level = 0
  light_floor = nil
  speak_on_ms = 0
  speak_off_ms = 0
  clear_speaking()
end

local function update_speaking(level, dt_ms)
  local attack = 1 - math.exp(-dt_ms / 30)
  local release = 1 - math.exp(-dt_ms / 200)
  if level > light_level then
    light_level = light_level + (level - light_level) * attack
  else
    light_level = light_level + (level - light_level) * release
  end
  if light_floor == nil then
    light_floor = level
  elseif level < light_floor then
    local fast = 1 - math.exp(-dt_ms / 20)
    light_floor = light_floor + (level - light_floor) * fast
  elseif not speaking then
    local slow = 1 - math.exp(-dt_ms / 2000)
    light_floor = light_floor + (light_level - light_floor) * slow
  end
  if light_floor < 0 then
    light_floor = 0
  end
  local on_threshold = light_floor + math.max(0.05, light_floor * 0.45)
  local off_threshold = light_floor + math.max(0.025, light_floor * 0.25)
  local next_speaking = speaking == true
  if next_speaking then
    if light_level < off_threshold then
      speak_off_ms = speak_off_ms + dt_ms
    else
      speak_off_ms = 0
    end
    if speak_off_ms >= 400 then
      next_speaking = false
      speak_on_ms = 0
      speak_off_ms = 0
    end
  else
    speak_off_ms = 0
    if light_level > on_threshold then
      speak_on_ms = speak_on_ms + dt_ms
    else
      speak_on_ms = 0
    end
    if speak_on_ms >= 100 then
      next_speaking = true
      speak_on_ms = 0
      speak_off_ms = 0
    end
  end
  set_speaking(next_speaking)
end

local function silent_ms(at, start)
  return (math.max(at, start) - start) / 16
end

local function end_silence(at, reason)
  if silent_start == nil then
    return nil
  end
  local start = silent_start
  silent_start = nil
  next_tick_sample = 0
  local sample = math.max(at, start)
  return {
    op = "event",
    name = "silence_end",
    data = { silent_ms = silent_ms(sample, start), reason = reason },
    at_sample = sample,
  }
end

local function on_event(event)
  local kind = event.event
  if kind == "session_start" then
    reset()
    active = true
    last_sample = tonumber(event.at_sample) or 0
    set_speaking(false)
    return nil
  end
  if kind == "session_toggle" then
    local action = event.data and event.data.action
    if action == "stop" then
      local actions = {}
      local ending = end_silence(tonumber(event.at_sample) or last_sample, "session_stop")
      if ending ~= nil then
        actions[#actions + 1] = ending
      end
      active = false
      clear_speaking()
      if #actions > 0 then
        return actions
      end
    elseif action == "start" then
      active = true
    end
    return nil
  end
  if kind == "session_stop" or (kind == "error" and event.state == "idle") then
    reset()
  end
  return nil
end

local function on_level(level, at_sample)
  if not active then
    return nil
  end
  local frame_start = last_sample
  local frame_end = math.max(at_sample, frame_start)
  last_sample = frame_end
  update_speaking(level, (frame_end - frame_start) / 16)
  local actions = {}
  if level < settings.threshold then
    if silent_start == nil then
      silent_start = frame_start
      next_tick_sample = frame_start + settings.tick_samples
      actions[#actions + 1] = {
        op = "event",
        name = "silence_start",
        data = {},
        at_sample = frame_start,
      }
    end
    while next_tick_sample <= frame_end do
      local at = next_tick_sample
      actions[#actions + 1] = {
        op = "event",
        name = "silence_tick",
        data = { silent_ms = silent_ms(at, silent_start) },
        at_sample = at,
      }
      next_tick_sample = next_tick_sample + settings.tick_samples
    end
  elseif silent_start ~= nil then
    local ending = end_silence(frame_start, "speech")
    if ending ~= nil then
      actions[#actions + 1] = ending
    end
  end
  if #actions == 0 then
    return nil
  end
  return actions
end

local function validate(cfg)
  parse_settings(cfg)
end

return {
  validate = validate,
  on_event = on_event,
  on_level = on_level,
}
