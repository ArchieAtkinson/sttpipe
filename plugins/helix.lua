local vb = require("sttpipe")
local sttpipe = vb

local config = vb.config
local key_delay_ms = config.key_delay_ms or 25
local delay_s = key_delay_ms / 1000

-- `[plugin_config.helix] leave_mode = "normal" | "insert"` (default "insert").
-- On a routed target the paste is forced into insert mode so chunks append in
-- order; with "normal", Helix is returned to normal mode afterwards so the mode
-- you started in is restored.
local helix_config = (config.plugin_config or {}).helix or {}
local leave_mode = helix_config.leave_mode or "insert"

local failed = false

local function key_step(name, mods)
  return { kind = "key", name = name, mods = mods or {} }
end

local function text_step(text)
  return { kind = "text", text = text }
end

-- Generic targets go through the `wtype` backend, which cannot carry a literal
-- newline, so text is split into segments separated by Return key presses.
-- Routed targets (a matched route, e.g. a Helix pane) receive the whole text as
-- one bracketed paste, newlines and all, so no splitting happens there.
local function add_text_steps(steps, text, single)
  if single then
    if text ~= "" then
      table.insert(steps, text_step(text))
    end
    return
  end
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
  table.insert(steps, key_step("i"))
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
  table.insert(steps, key_step("i"))
end

-- Sends each step through the `input` service, sleeping `key_delay_ms` between
-- invocations. `target` is the resolved target table for routed targets, or nil
-- for generic targets (which selects the default backend, `wtype`). The first
-- failure is fatal: it is logged and raised with `vb.fail`, and every later
-- batch is dropped.
local function send_step(step, target)
  local result
  if step.kind == "key" then
    result = vb.input.key(target, step.name, step.mods)
  else
    result = vb.input.text(target, step.text)
  end
  local ok = type(result) == "table" and result.ok == true
  if not ok then
    failed = true
    local detail = type(result) == "table" and result.error or "input is not available"
    local message = "input failed: " .. tostring(detail)
    vb.log(message)
    vb.fail(message)
    return false
  end
  return true
end

-- Sends each step through the `input` service, sleeping `key_delay_ms` between
-- invocations. `target` is the resolved target table for routed targets, or nil
-- for generic targets (which selects the default backend, `wtype`).
--
-- Before the first text paste on a routed target, `Escape` then `i` guarantee
-- insert mode: Helix pastes at the cursor in insert mode (the cursor advances,
-- so chunks append in order), but pastes before the selection in normal mode
-- (the cursor stays put, which reverses streamed chunks). `Escape` is a no-op
-- in normal mode and leaves the cursor in place. The first failure is fatal: it
-- is logged and raised with `vb.fail`, and every later batch is dropped.
local function execute(steps, target)
  if failed then
    return false
  end
  local routed = target ~= nil
  local pending = {}
  for _, step in ipairs(steps) do
    if step.kind == "key" or (step.text ~= nil and step.text ~= "") then
      table.insert(pending, step)
    end
  end
  local ensured = false
  local count = #pending
  for index = 1, count do
    local step = pending[index]
    if routed and not ensured and step.kind ~= "key" then
      ensured = true
      if not send_step(key_step("Escape"), target) then
        return false
      end
      if not send_step(key_step("i"), target) then
        return false
      end
    end
    if not send_step(step, target) then
      return false
    end
    if index < count then
      vb.sleep(delay_s)
    end
  end
  if ensured and leave_mode == "normal" then
    if not send_step(key_step("Escape"), target) then
      return false
    end
  end
  return true
end

local function flush_text(steps, pending, single)
  if pending.text ~= nil then
    add_text_steps(steps, pending.text, single)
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

-- True when the current target is a routed (non-generic) target this plugin
-- owns. The resolved target is returned so the caller can pass it to `input`.
local function resolve_target()
  local ok, target = pcall(sttpipe.target)
  if not ok or type(target) ~= "table" then
    return nil
  end
  if target.kind == "target" then
    return target
  end
  return nil
end

local function on_ops(ops)
  if failed then
    return
  end
  local target = resolve_target()
  local single = target ~= nil and target.backend ~= "wtype"
  local steps = {}
  local pending = { text = nil, segment = nil }
  for _, op in ipairs(ops) do
    local kind = op.op
    if kind == "append" then
      local text = op.text or ""
      if pending.text ~= nil and pending.segment ~= op.segment then
        flush_text(steps, pending, single)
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
      flush_text(steps, pending, single)
      add_delete_steps(steps, op.count or 0)
      local text = op.text or ""
      if text ~= "" then
        add_text_steps(steps, text, single)
      end
    elseif kind == "command" then
      flush_text(steps, pending, single)
      -- Generic plugin commands pass through every consumer's on_ops; ignore
      -- ones this plugin does not act on instead of logging noise.
      handle_command_steps(steps, op.name, op.args, false)
    else
      vb.log("unsupported output op: " .. tostring(kind))
    end
  end
  flush_text(steps, pending, single)
  execute(steps, target)
end

local function on_command(name, args)
  if name == "jumplist" or name == "type_marker" then
    if not failed then
      local target = resolve_target()
      local steps = {}
      handle_command_steps(steps, name, args, true)
      execute(steps, target)
    end
    return true
  end
  vb.log("unsupported plugin command: " .. tostring(name))
  return false
end

return {
  commands = { "jumplist", "type_marker" },
  requires = { "context", "input" },
  on_ops = on_ops,
  on_command = on_command,
}
