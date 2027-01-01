local vb = require("sttpipe")

local config = vb.config

local DEFAULT_TIMEOUT_MS = 1000
local DEFAULT_TICK_MS = 250
local ALLOWED_KEYS = {
  timeout_ms = true,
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

  local timeout_ms = raw.timeout_ms
  if timeout_ms == nil then
    timeout_ms = DEFAULT_TIMEOUT_MS
  end
  if
    type(timeout_ms) ~= "number"
    or math.type(timeout_ms) ~= "integer"
    or timeout_ms <= 0
  then
    error("plugin_config.silence.timeout_ms must be a positive integer", 0)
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
    timeout_ms = timeout_ms,
    timeout_samples = timeout_ms * 16,
    tick_ms = tick_ms,
    tick_samples = tick_ms * 16,
  }
end

local parsed_ok, settings = pcall(parse_settings, config)
if not parsed_ok then
  settings = parse_settings({})
end

local active = false
local silence_start = 0
local in_silence = false
local next_tick_sample = 0
local speaking = nil

local function set_speaking(on)
  if speaking ~= on then
    vb.display("speaking", { type = "light", on = on })
    speaking = on
  end
end

local function reset()
  active = false
  silence_start = 0
  in_silence = false
  next_tick_sample = 0
  -- Keep the published value in the display store: the overlay owns the
  -- indicator's lifetime and animates it out. Forget the local cache so the
  -- next session publishes a fresh value.
  speaking = nil
end

local function silent_ms(at, from)
  return (math.max(at, from) - from) / 16
end

local function end_silence(at, reason)
  if not in_silence then
    return nil
  end
  local start = silence_start
  in_silence = false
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
    set_speaking(false)
    return nil
  end
  if kind == "session_toggle" then
    local action = event.data and event.data.action
    if action == "stop" then
      local at = tonumber(event.at_sample) or silence_start
      local actions = {}
      local ending = end_silence(at, "session_stop")
      if ending ~= nil then
        actions[#actions + 1] = ending
      end
      reset()
      if #actions > 0 then
        return actions
      end
    elseif action == "start" then
      active = true
    end
    return nil
  end
  if kind == "session_stop" or (kind == "error" and event.state == "idle") then
    local at = tonumber(event.at_sample) or silence_start
    local actions = {}
    local ending = end_silence(at, "session_stop")
    if ending ~= nil then
      actions[#actions + 1] = ending
    end
    reset()
    if #actions > 0 then
      return actions
    end
  end
  return nil
end

local function on_token(_token, at_sample)
  if not active then
    return nil
  end
  local at = tonumber(at_sample) or silence_start
  local actions = {}
  if in_silence then
    local ending = end_silence(at, "speech")
    if ending ~= nil then
      actions[#actions + 1] = ending
    end
  end
  set_speaking(true)
  if #actions == 0 then
    return nil
  end
  return actions
end

-- The daemon's `speech` service owns the last-activity sample (the sample of
-- the most recent committed token), so this plugin reads it instead of
-- tracking token timing itself. It only records the start of each silence
-- stretch, taken when the stretch begins.
local function on_tick(at_sample)
  if not active then
    return nil
  end
  local at = tonumber(at_sample) or silence_start
  if not in_silence then
    local last = vb.speech.last_activity_sample()
    if at - last >= settings.timeout_samples then
      in_silence = true
      silence_start = last
      next_tick_sample = at + settings.tick_samples
      set_speaking(false)
      return {
        {
          op = "event",
          name = "silence_start",
          data = {},
          at_sample = at,
        },
      }
    end
    return nil
  end
  local actions = {}
  while next_tick_sample <= at do
    local tick_at = next_tick_sample
    actions[#actions + 1] = {
      op = "event",
      name = "silence_tick",
      data = { silent_ms = silent_ms(tick_at, silence_start) },
      at_sample = tick_at,
    }
    next_tick_sample = next_tick_sample + settings.tick_samples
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
  requires = { "speech" },
  on_event = on_event,
  on_tick = on_tick,
  on_token = on_token,
}
