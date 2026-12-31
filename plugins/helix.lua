local vb = require("voice_bridge")

local config = vb.config
local wtype = config.wtype_bin or "wtype"
if type(wtype) ~= "string" or wtype == "" then
  wtype = "wtype"
end
local key_delay_ms = config.key_delay_ms or 25
local delay_s = key_delay_ms / 1000

local failed = false

local function key_step(name, mods)
  return { kind = "key", name = name, mods = mods or {} }
end

local function text_step(text)
  return { kind = "text", text = text }
end

local function add_text_steps(steps, text)
  local start = 1
  while true do
    local newline = string.find(text, "\n", start, true)
    local part
    if newline then
      part = string.sub(text, start, newline - 1)
    else
      part = string.sub(text, start)
    end
    if part ~= "" then
      table.insert(steps, text_step(part))
    end
    if not newline then
      break
    end
    table.insert(steps, key_step("Return"))
    start = newline + 1
  end
end

local function add_marker_steps(steps, number)
  local value = math.floor(tonumber(number) or 0)
  table.insert(steps, text_step("[M" .. tostring(value) .. "] "))
  table.insert(steps, key_step("Escape"))
  table.insert(steps, key_step("s", { "ctrl" }))
  table.insert(steps, text_step("i"))
end

local function add_delete_steps(steps, count)
  local n = tonumber(count) or 0
  for _ = 1, n do
    table.insert(steps, key_step("BackSpace"))
  end
end

local function add_jumplist_steps(steps)
  table.insert(steps, key_step("Escape"))
  table.insert(steps, key_step("s", { "ctrl" }))
  table.insert(steps, text_step("i"))
end

local function step_argv(step)
  if step.kind == "key" then
    local argv = { wtype }
    for _, mod in ipairs(step.mods) do
      table.insert(argv, "-M")
      table.insert(argv, mod)
    end
    table.insert(argv, "-k")
    table.insert(argv, step.name)
    for _, mod in ipairs(step.mods) do
      table.insert(argv, "-m")
      table.insert(argv, mod)
    end
    return argv
  end
  if step.text == nil or step.text == "" then
    return nil
  end
  return { wtype, "--", step.text }
end

local function failure_detail(result)
  if result.error ~= nil and result.error ~= "" then
    return tostring(result.error)
  end
  if result.timed_out then
    return "timed out"
  end
  local detail = "exit status " .. tostring(result.code)
  if result.stderr ~= nil and result.stderr ~= "" then
    detail = detail .. ": " .. tostring(result.stderr)
  end
  return detail
end

local function execute(steps)
  if failed then
    return false
  end
  local pending = {}
  for _, step in ipairs(steps) do
    local argv = step_argv(step)
    if argv ~= nil then
      table.insert(pending, argv)
    end
  end
  for index, argv in ipairs(pending) do
    if failed then
      return false
    end
    local result = vb.run(argv)
    local ok = result.error == nil
      and not result.timed_out
      and result.code == 0
    if not ok then
      failed = true
      local message = "wtype failed: " .. failure_detail(result)
      vb.log(message)
      vb.fail(message)
      return false
    end
    if index < #pending then
      vb.sleep(delay_s)
    end
  end
  return true
end

local function flush_text(steps, pending)
  if pending.text ~= nil then
    add_text_steps(steps, pending.text)
    pending.text = nil
    pending.segment = nil
  end
end

local function handle_command_steps(steps, name, args, log_unknown)
  if name == "jumplist" then
    add_jumplist_steps(steps)
    return true
  end
  if name == "type_marker" then
    add_marker_steps(steps, args and args.number)
    return true
  end
  if log_unknown then
    vb.log("unsupported plugin command: " .. tostring(name))
  end
  return false
end

local function on_ops(ops)
  if failed then
    return
  end
  local steps = {}
  local pending = { text = nil, segment = nil }
  for _, op in ipairs(ops) do
    local kind = op.op
    if kind == "append" then
      local text = op.text or ""
      if pending.text ~= nil and pending.segment ~= op.segment then
        flush_text(steps, pending)
      end
      if text ~= "" then
        if pending.text == nil then
          pending.text = text
          pending.segment = op.segment
        else
          pending.text = pending.text .. text
        end
      end
    elseif kind == "replace" then
      flush_text(steps, pending)
      add_delete_steps(steps, op.count or 0)
      local text = op.text or ""
      if text ~= "" then
        add_text_steps(steps, text)
      end
    elseif kind == "command" then
      flush_text(steps, pending)
      -- Generic plugin commands pass through every consumer's on_ops; ignore
      -- ones this plugin does not act on instead of logging noise.
      handle_command_steps(steps, op.name, op.args, false)
    else
      vb.log("unsupported output op: " .. tostring(kind))
    end
  end
  flush_text(steps, pending)
  execute(steps)
end

local function on_command(name, args)
  if name == "jumplist" or name == "type_marker" then
    if not failed then
      local steps = {}
      handle_command_steps(steps, name, args, true)
      execute(steps)
    end
    return true
  end
  vb.log("unsupported plugin command: " .. tostring(name))
  return false
end

return {
  commands = { "jumplist", "type_marker" },
  on_ops = on_ops,
  on_command = on_command,
}
