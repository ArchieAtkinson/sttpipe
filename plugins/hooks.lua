local vb = require("voice_bridge")

local config = vb.config

local job_commands = {}

local function log_command_error(command, detail)
  vb.log("hook command failed: " .. command .. ": " .. detail)
end

local function validate(cfg)
  local hooks = cfg.hooks
  if hooks == nil then
    return
  end
  if type(hooks) ~= "table" then
    error("hooks must be a table of lists of strings", 0)
  end
  for name in pairs(hooks) do
    if type(name) ~= "string" or name:match("^%s*$") then
      error("hook event name must be a non-empty string", 0)
    end
  end
end

local function commands_for(hooks, event_name)
  local result = {}
  if hooks == nil then
    return result
  end
  local commands = hooks[event_name]
  if commands == nil then
    return result
  end
  local index = 1
  while true do
    local command = commands[index]
    if command == nil then
      break
    end
    result[#result + 1] = command
    index = index + 1
  end
  return result
end

local function json_type(value)
  if type(value) ~= "table" then
    return type(value)
  end
  local metatable = getmetatable(value)
  if metatable ~= nil and metatable.__vb_json_type ~= nil then
    return metatable.__vb_json_type
  end
  if #value > 0 then
    return "array"
  end
  return "object"
end

local function decode_json(text)
  local ok, decoded = pcall(vb.json.decode, text)
  if not ok then
    error("invalid hook action JSON: " .. tostring(decoded), 0)
  end
  return decoded
end

local function require_string(item, key)
  local value = item[key]
  if type(value) ~= "string" then
    error("hook action field '" .. key .. "' must be a string", 0)
  end
  return value
end

local function require_count(item, key)
  local value = item[key]
  if
    type(value) ~= "number"
    or math.type(value) ~= "integer"
    or value < 0
  then
    error(
      "hook action field '" .. key .. "' must be a non-negative integer",
      0
    )
  end
  return value
end

local function require_args(item, key)
  local value = item[key]
  if json_type(value) ~= "object" then
    error("hook action field '" .. key .. "' must be an object", 0)
  end
  return value
end

local function parse_actions(text)
  local raw = decode_json(text)
  if json_type(raw) ~= "array" then
    error("hook actions must be a JSON list", 0)
  end
  local actions = {}
  for index = 1, #raw do
    local item = raw[index]
    if json_type(item) ~= "object" then
      error("each hook action must be an object", 0)
    end
    local op = item.op
    if type(op) ~= "string" then
      error("hook action field 'op' must be a string", 0)
    end
    if op == "append" then
      actions[#actions + 1] = {
        op = "append",
        text = require_string(item, "text"),
      }
    elseif op == "remove" then
      actions[#actions + 1] = {
        op = "remove",
        count = require_count(item, "count"),
      }
    elseif op == "replace" then
      local count = require_count(item, "count")
      local text = require_string(item, "text")
      actions[#actions + 1] = { op = "replace", count = count, text = text }
    elseif op == "trigger" then
      local command = require_string(item, "command")
      local args = require_args(item, "args")
      actions[#actions + 1] = { op = "trigger", command = command, args = args }
    elseif op == "command" then
      local name = require_string(item, "name")
      local args = require_args(item, "args")
      actions[#actions + 1] = { op = "command", name = name, args = args }
    elseif op == "event" then
      local name = require_string(item, "name")
      if name:match("^%s*$") then
        error("hook action field 'name' must not be empty", 0)
      end
      local data = item.data
      if data == nil then
        data = {}
      elseif json_type(data) ~= "object" then
        error("hook action field 'data' must be an object", 0)
      end
      local at_sample = item.at_sample
      if at_sample ~= nil then
        if
          type(at_sample) ~= "number"
          or math.type(at_sample) ~= "integer"
          or at_sample < 0
        then
          error(
            "hook action field 'at_sample' must be a non-negative integer",
            0
          )
        end
      end
      actions[#actions + 1] = {
        op = "event",
        name = name,
        data = data,
        at_sample = at_sample,
      }
    else
      error("unknown hook action op: '" .. op .. "'", 0)
    end
  end
  return actions
end

local function on_event(event)
  local hooks = config.hooks
  local event_name = event.event
  local commands = commands_for(hooks, event_name)
  if #commands == 0 then
    return nil
  end
  local payload = vb.json.encode(event)
  local timeout_ms = config.hook_timeout_ms or 2000
  for _, command in ipairs(commands) do
    local argv_ok, argv = pcall(vb.command_argv, command)
    if not argv_ok then
      log_command_error(command, tostring(argv))
    elseif #argv == 0 then
      log_command_error(command, "empty hook command")
    else
      local spawn_ok, result = pcall(vb.spawn, argv, {
        stdin = payload,
        timeout_ms = timeout_ms,
      })
      if spawn_ok then
        job_commands[result] = command
      else
        log_command_error(command, tostring(result))
      end
    end
  end
  return nil
end

local function command_text(job)
  local command = job_commands[job.id]
  if command ~= nil then
    job_commands[job.id] = nil
    return command
  end
  local parts = {}
  local argv = job.argv or {}
  for index = 1, #argv do
    parts[index] = tostring(argv[index])
  end
  return table.concat(parts, " ")
end

local function on_job(job, result)
  local command = command_text(job)
  if result.error ~= nil and result.error ~= "" then
    log_command_error(command, tostring(result.error))
    return nil
  end
  if result.timed_out then
    vb.log("hook command timed out: " .. command)
    return nil
  end
  if result.code ~= 0 then
    vb.log("hook command failed (" .. tostring(result.code) .. "): " .. command)
    return nil
  end
  local ok, actions = pcall(parse_actions, result.stdout or "")
  if not ok then
    log_command_error(command, tostring(actions))
    return nil
  end
  return actions
end

return {
  validate = validate,
  on_event = on_event,
  on_job = on_job,
}
