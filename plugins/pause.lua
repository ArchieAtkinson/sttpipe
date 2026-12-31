local vb = require("voice_bridge")

local config = vb.config

local DEFAULT_PAUSE_MS = 1500
local ALLOWED_KEYS = {
  pause_ms = true,
  action = true,
  tag = true,
  emit_marker = true,
}
local ACTIONS = {
  paragraph = true,
  marker = true,
  tag = true,
  stop = true,
  none = true,
}

local function parse_settings(cfg)
  local raw = nil
  local plugin_config = cfg and cfg.plugin_config
  if plugin_config ~= nil then
    if type(plugin_config) ~= "table" then
      error("plugin_config must be a table", 0)
    end
    raw = plugin_config.pause
  end
  if raw == nil then
    raw = {}
  end
  if type(raw) ~= "table" then
    error("plugin_config.pause must be a table", 0)
  end
  for key in pairs(raw) do
    if not ALLOWED_KEYS[key] then
      error("unknown plugin_config.pause key: " .. tostring(key), 0)
    end
  end

  local pause_ms = raw.pause_ms
  if pause_ms == nil then
    pause_ms = DEFAULT_PAUSE_MS
  end
  if
    type(pause_ms) ~= "number"
    or math.type(pause_ms) ~= "integer"
    or pause_ms <= 0
  then
    error("plugin_config.pause.pause_ms must be a positive integer", 0)
  end

  local action = raw.action
  if action == nil then
    action = "paragraph"
  end
  if type(action) ~= "string" or not ACTIONS[action] then
    error(
      "plugin_config.pause.action must be one of paragraph, marker, tag, stop, none",
      0
    )
  end

  local emit_marker = raw.emit_marker
  if emit_marker == nil then
    emit_marker = false
  end
  if type(emit_marker) ~= "boolean" then
    error("plugin_config.pause.emit_marker must be a boolean", 0)
  end

  local tag = raw.tag
  if tag ~= nil then
    if type(tag) ~= "string" or tag:match("^%s*$") then
      error("plugin_config.pause.tag must be a non-empty string", 0)
    end
  end
  if action == "tag" and tag == nil then
    error(
      "plugin_config.pause.tag is required when action is 'tag'",
      0
    )
  end

  return {
    pause_ms = pause_ms,
    action = action,
    tag = tag,
    emit_marker = emit_marker,
  }
end

local parsed_ok, settings = pcall(parse_settings, config)
if not parsed_ok then
  settings = parse_settings({})
end

local acted = false
local baseline_tokens = nil

local function token_count(timeline)
  if type(timeline) ~= "table" then
    return 0
  end
  local tokens = timeline.tokens
  if type(tokens) ~= "table" then
    return 0
  end
  local count = 0
  for _ in pairs(tokens) do
    count = count + 1
  end
  return count
end

local function build_actions(silent_ms)
  local actions = {}
  if settings.emit_marker then
    actions[#actions + 1] = {
      op = "event",
      name = "silence",
      data = { duration_ms = math.floor(silent_ms) },
    }
  end
  if settings.action == "paragraph" then
    actions[#actions + 1] = {
      op = "trigger",
      command = "end-paragraph",
      args = {},
    }
  elseif settings.action == "marker" then
    actions[#actions + 1] = {
      op = "command",
      name = "marker",
      args = {},
    }
  elseif settings.action == "tag" then
    actions[#actions + 1] = {
      op = "trigger",
      command = "tag",
      args = { name = settings.tag },
    }
  elseif settings.action == "stop" then
    actions[#actions + 1] = {
      op = "trigger",
      command = "session-toggle",
      args = {},
    }
  end
  if #actions == 0 then
    return nil
  end
  return actions
end

local function on_event(event)
  local kind = event.event
  if kind == "session_start" then
    acted = false
    baseline_tokens = token_count(event.timeline)
    return nil
  end
  if kind == "silence_start" then
    acted = false
    return nil
  end
  if kind ~= "silence_tick" or acted then
    return nil
  end
  if event.state ~= "recording" then
    return nil
  end
  local silent_ms = tonumber(event.data and event.data.silent_ms) or 0
  if silent_ms < settings.pause_ms then
    return nil
  end
  local tokens = token_count(event.timeline)
  if tokens <= (baseline_tokens or 0) then
    return nil
  end
  acted = true
  baseline_tokens = tokens
  return build_actions(silent_ms)
end

local function validate(cfg)
  parse_settings(cfg)
end

return {
  validate = validate,
  on_event = on_event,
}
