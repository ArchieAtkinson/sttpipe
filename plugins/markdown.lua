local vb = require("sttpipe")

local config = vb.config

local function trim(text)
  return (text:gsub("^%s+", ""):gsub("%s+$", ""))
end

local function format_thought(body, final_)
  local escaped = body:gsub("%*", "\\*")
  if final_ then
    return "*" .. escaped .. "*"
  end
  return "*" .. escaped
end

local function format_comment(body, final_)
  if not final_ then
    local trailing = 0
    local index = #body
    while index >= 1 and body:sub(index, index) == "-" do
      trailing = trailing + 1
      index = index - 1
    end
    if trailing % 2 == 1 then
      body = body:sub(1, -2)
    end
  end
  local escaped = body:gsub("%-%-", "- -")
  if final_ then
    return "<!-- " .. escaped .. " -->"
  end
  return "<!-- " .. escaped
end

-- Block tags wrap a segment as a markdown list item, quote or heading. They
-- emit a line prefix with no closing delimiter, so the open (non-final) and
-- final forms are identical.
local BLOCK_TAGS = {
  bullet = true,
  numbered = true,
  quote = true,
  heading = true,
}

local function format_block(tag, body)
  if tag == "quote" then
    return "> " .. body:gsub("\n", "\n> ")
  end
  if tag == "bullet" then
    return "- " .. body:gsub("\n", "\n  ")
  end
  if tag == "numbered" then
    return "1. " .. body:gsub("\n", "\n   ")
  end
  -- A heading has to stay on a single line.
  return "## " .. body:gsub("\n", " ")
end

local function format(tag, raw, final_)
  if tag ~= "comment" and tag ~= "thought" and not BLOCK_TAGS[tag] then
    return nil
  end
  local body = trim(raw)
  if body == "" then
    return ""
  end
  if tag == "thought" then
    return format_thought(body, final_)
  end
  if tag == "comment" then
    return format_comment(body, final_)
  end
  return format_block(tag, body)
end

local markers_path = config.markers_path
if type(markers_path) ~= "string" or markers_path == "" then
  markers_path = (config.state_dir or ".") .. "/markers.md"
end

local next_number = nil
local pending_marker = nil
local state = "idle"
local tag = "prose"
local stopping = false

local function load_next_number()
  local next_value = 1
  local file = io.open(markers_path, "rb")
  if file ~= nil then
    for line in file:lines() do
      local digits = line:match("^%- %[M(%d+)%]")
      if digits ~= nil then
        local number = tonumber(digits)
        if number ~= nil and number + 1 > next_value then
          next_value = number + 1
        end
      end
    end
    file:close()
  end
  next_number = next_value
end

local function allocate_number()
  if next_number == nil then
    load_next_number()
  end
  local number = next_number
  next_number = number + 1
  return number
end

local function ensure_parent_dir()
  local dir = markers_path:match("^(.*)/[^/]+$")
  if dir ~= nil and dir ~= "" then
    pcall(vb.run, { "mkdir", "-p", dir })
  end
end

local function log_marker(number, marker_tag, text)
  local collapsed = trim((text or ""):gsub("%s+", " "))
  local body = collapsed
  if body == "" then
    body = "(no utterance)"
  end
  local timestamp = os.date("%Y-%m-%d %H:%M:%S")
  local line = string.format(
    "- [M%d] %s [%s] \u{2014} %s\n",
    number,
    timestamp,
    marker_tag or tag,
    body
  )
  ensure_parent_dir()
  local probe = io.open(markers_path, "rb")
  if probe == nil then
    local header = io.open(markers_path, "wb")
    if header == nil then
      vb.log("markdown: failed to create " .. markers_path)
      return
    end
    header:write("# sttpipe markers\n\n")
    header:close()
  else
    probe:close()
  end
  local file = io.open(markers_path, "ab")
  if file == nil then
    vb.log("markdown: failed to append to " .. markers_path)
    return
  end
  file:write(line)
  file:close()
end

local function on_event(event)
  if type(event.state) == "string" then
    state = event.state
  end
  if type(event.tag) == "string" then
    tag = event.tag
  end
  local kind = event.event
  if kind == "session_start" then
    stopping = false
  elseif kind == "session_stop" then
    stopping = false
  elseif kind == "session_toggle" then
    local action = event.data and event.data.action
    if action == "start" then
      stopping = false
    elseif action == "stop" then
      stopping = true
    end
  elseif kind == "error" and event.state == "idle" then
    stopping = false
    pending_marker = nil
  elseif kind == "segment_final" then
    if pending_marker ~= nil then
      local number = pending_marker
      pending_marker = nil
      local data = event.data or {}
      log_marker(number, data.tag or tag, data.text or "")
    end
  end
end

-- Block commands start a new segment carrying the tag so each item, quote or
-- heading lands on its own line. While idle they just set the tag.
local function block_command(name)
  if stopping then
    return true
  end
  if state == "recording" then
    return {
      {
        op = "boundary",
        paragraph_end = true,
        next_tag = name,
      },
    }
  end
  return {
    {
      op = "trigger",
      command = "tag",
      args = { name = name },
    },
  }
end

local function on_command(name, args)
  if BLOCK_TAGS[name] then
    return block_command(name)
  end
  if name ~= "marker" then
    return false
  end
  if stopping then
    return true
  end
  local number = allocate_number()
  if state == "recording" then
    pending_marker = number
    return {
      {
        op = "boundary",
        paragraph_end = false,
        after = {
          {
            op = "command",
            name = "type_marker",
            args = { number = number },
          },
        },
      },
    }
  end
  log_marker(number, tag, "")
  return {
    {
      op = "command",
      name = "type_marker",
      args = { number = number },
    },
  }
end

return {
  commands = { "marker", "bullet", "numbered", "quote", "heading" },
  keybinds = {
    { key = "m", label = "marker", command = "marker" },
    { key = "b", label = "bullet", command = "bullet" },
    { key = "n", label = "numbered", command = "numbered" },
    { key = "q", label = "quote", command = "quote" },
    { key = "h", label = "heading", command = "heading" },
  },
  format = format,
  on_event = on_event,
  on_command = on_command,
}
