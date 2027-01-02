local vb = require("sttpipe")

local DEFAULT_TAG = "prose"

local function set_tag_action()
  return { op = "trigger", command = "tag", args = { name = DEFAULT_TAG } }
end

local function current_tag(event)
  if event.tag ~= nil then
    return event.tag
  end
  if event.data ~= nil then
    return event.data.tag
  end
  return nil
end

-- A tag explicitly chosen while idle is kept for the next session start.
-- Tags left over from a finished session are not recorded here, so a fast
-- stop -> start without draining still resets to prose.
local idle_selected_tag = nil

local function on_event(event)
  local kind = event.event
  if kind == "tag" and event.state == "idle" then
    local name = event.data and event.data.name
    if type(name) == "string" and name ~= "" then
      idle_selected_tag = name
    end
    return nil
  end
  if kind == "startup" then
    if current_tag(event) ~= DEFAULT_TAG then
      return { set_tag_action() }
    end
    return nil
  end
  if kind == "session_start" then
    local selected = idle_selected_tag
    idle_selected_tag = nil
    local tag = current_tag(event)
    if selected ~= nil and selected == tag then
      return nil
    end
    if tag ~= DEFAULT_TAG then
      return { set_tag_action() }
    end
  elseif kind == "session_stop" then
    idle_selected_tag = nil
    if current_tag(event) ~= DEFAULT_TAG then
      return { set_tag_action() }
    end
  elseif kind == "error" and event.state == "idle" then
    idle_selected_tag = nil
    if current_tag(event) ~= DEFAULT_TAG then
      return { set_tag_action() }
    end
  end
  return nil
end

local function on_command(name, _args)
  if name ~= "end-paragraph" then
    return false
  end
  return {
    {
      op = "boundary",
      paragraph_end = true,
      next_tag = DEFAULT_TAG,
      after = {},
    },
  }
end

return {
  commands = { "end-paragraph" },
  keybinds = {
    { key = "enter", label = "end paragraph", command = "end-paragraph" },
    { key = "s", label = "session toggle", trigger = "session-toggle" },
    { key = "1", label = "prose", trigger = "tag", args = { name = "prose" } },
    { key = "2", label = "comment", trigger = "tag", args = { name = "comment" } },
    { key = "3", label = "thought", trigger = "tag", args = { name = "thought" } },
  },
  on_event = on_event,
  on_command = on_command,
}
