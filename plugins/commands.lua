local vb = require("voice_bridge")

local config = vb.config

local DEFAULT_GUARD = "vex"
local DEFAULT_PHRASES = {
  marker = { "mark", "marker" },
  paragraph = { "blank", "paragraph", "para" },
  prose = { "norm", "text", "prose", "pros" },
  comment = { "note", "comment" },
  thought = { "thought", "think" },
}

local ALLOWED_PHRASE_KEYS = {
  marker = true,
  paragraph = true,
  prose = true,
  comment = true,
  thought = true,
}

local function normalize(text)
  if type(text) ~= "string" then
    return ""
  end
  local word = text:lower()
  word = word:gsub("^[%s%p]+", "")
  word = word:gsub("[%s%p]+$", "")
  return word
end

local function phrase_words(text)
  local words = {}
  for part in text:gmatch("%S+") do
    local word = normalize(part)
    if word == "" then
      return nil
    end
    words[#words + 1] = word
  end
  if #words == 0 then
    return nil
  end
  return words
end

local function parse_guard(raw)
  if type(raw) ~= "string" then
    error("commands.guard must be a string", 0)
  end
  local trimmed = raw:gsub("^%s+", ""):gsub("%s+$", "")
  if trimmed == "" then
    error("commands.guard must be a non-empty word", 0)
  end
  if trimmed:find("%s") ~= nil then
    error("commands.guard must be a single word", 0)
  end
  local guard = normalize(trimmed)
  if guard == "" then
    error("commands.guard must be a non-empty word", 0)
  end
  return guard
end

local function forbidden_prefix(a, b)
  if #a > #b then
    return false
  end
  for index = 1, #a do
    if a[index] ~= b[index] then
      return false
    end
  end
  return true
end

local function parse_config(raw)
  local guard = DEFAULT_GUARD
  local phrases = {}
  for action, defaults in pairs(DEFAULT_PHRASES) do
    local sequences = {}
    for _, phrase in ipairs(defaults) do
      sequences[#sequences + 1] = phrase_words(phrase)
    end
    phrases[action] = sequences
  end

  if raw ~= nil then
    if type(raw) ~= "table" then
      error("commands must be a table", 0)
    end
    for key in pairs(raw) do
      if key ~= "guard" and key ~= "phrases" then
        error("unknown commands key: " .. tostring(key), 0)
      end
    end
    if raw.guard ~= nil then
      guard = parse_guard(raw.guard)
    end
    if raw.phrases ~= nil then
      if type(raw.phrases) ~= "table" then
        error("commands.phrases must be a table of lists of strings", 0)
      end
      for action, list in pairs(raw.phrases) do
        if type(action) ~= "string" then
          error("commands.phrases must be a table of lists of strings", 0)
        end
        if not ALLOWED_PHRASE_KEYS[action] then
          error("unknown command phrase: " .. tostring(action), 0)
        end
        if type(list) ~= "table" then
          error("commands.phrases." .. action .. " must be a list of strings", 0)
        end
        local count = 0
        for key in pairs(list) do
          if type(key) ~= "number" then
            error("commands.phrases." .. action .. " must be a list of strings", 0)
          end
          count = count + 1
        end
        if count == 0 then
          error("commands.phrases." .. action .. " must not be empty", 0)
        end
        local sequences = {}
        for index = 1, count do
          local phrase = list[index]
          if type(phrase) ~= "string" then
            error("commands.phrases." .. action .. " must be a list of strings", 0)
          end
          local words = phrase_words(phrase)
          if words == nil then
            error("commands.phrases." .. action .. " contains an empty phrase", 0)
          end
          sequences[#sequences + 1] = words
        end
        phrases[action] = sequences
      end
    end
  end

  local entries = {}
  for action, sequences in pairs(phrases) do
    for _, words in ipairs(sequences) do
      local full = { guard }
      for _, word in ipairs(words) do
        full[#full + 1] = word
      end
      entries[#entries + 1] = { action = action, words = full }
    end
  end
  table.sort(entries, function(a, b)
    return table.concat(a.words, "\0") < table.concat(b.words, "\0")
  end)
  for first = 1, #entries do
    for second = 1, #entries do
      if first ~= second then
        local a = entries[first].words
        local b = entries[second].words
        if forbidden_prefix(a, b) then
          error("ambiguous command phrases: one is a prefix of another", 0)
        end
      end
    end
  end
  return guard, entries
end

local parsed_ok, parsed_guard, parsed_entries = pcall(parse_config, config.commands)
local guard = DEFAULT_GUARD
local entries = {}
if parsed_ok then
  guard = parsed_guard
  entries = parsed_entries
else
  local _, fallback_entries = parse_config(nil)
  entries = fallback_entries
end

local function match_prefix(words)
  local has_prefix = false
  local complete = nil
  for _, entry in ipairs(entries) do
    local expected = entry.words
    if #words <= #expected then
      local same = true
      for index = 1, #words do
        if words[index] ~= expected[index] then
          same = false
          break
        end
      end
      if same then
        has_prefix = true
        if #words == #expected then
          complete = entry
        end
      end
    end
  end
  return has_prefix, complete
end

local candidate = nil
local drop_punctuation_segment = nil
local after_command = nil

local function command_action(command)
  if command == "marker" then
    -- The markdown plugin owns marker numbering, logging and Helix typing.
    return { op = "command", name = "marker", args = {} }
  end
  if command == "paragraph" then
    return { op = "trigger", command = "end-paragraph", args = {} }
  end
  return { op = "trigger", command = "tag", args = { name = command } }
end

local function retag(token, segment, tag)
  return {
    text = token.text,
    segment = segment,
    tag = tag,
    t0_sample = token.t0_sample,
    t1_sample = token.t1_sample,
  }
end

local function handle_token(token, normalized)
  local segment = token.segment

  if candidate ~= nil and candidate.segment ~= segment then
    local released = candidate.tokens
    candidate = nil
    if normalized == guard then
      candidate = { tokens = { token }, words = { normalized }, segment = segment }
      return { tokens = released }
    end
    released[#released + 1] = token
    return { tokens = released }
  end

  if candidate == nil then
    if normalized == guard then
      candidate = { tokens = { token }, words = { normalized }, segment = segment }
      return {}
    end
    return { tokens = { token } }
  end

  candidate.tokens[#candidate.tokens + 1] = token
  if normalized == "" then
    return {}
  end
  candidate.words[#candidate.words + 1] = normalized

  local is_prefix, complete = match_prefix(candidate.words)
  if not is_prefix then
    local released = candidate.tokens
    candidate = nil
    return { tokens = released }
  end
  if complete ~= nil then
    local command = complete.action
    candidate = nil
    drop_punctuation_segment = segment
    local creates_boundary = command == "marker"
      or command == "paragraph"
      or command ~= token.tag
    if creates_boundary then
      after_command = { segment = segment, flushes = 0, tokens = {} }
    end
    vb.log("commands: " .. command)
    return { tokens = {}, actions = { command_action(command) } }
  end
  return {}
end

local function feed(token)
  local normalized = normalize(token.text)
  local segment = token.segment

  if drop_punctuation_segment ~= nil then
    if segment == drop_punctuation_segment and normalized == "" then
      return {}
    end
    drop_punctuation_segment = nil
  end

  if after_command ~= nil then
    if segment == after_command.segment then
      after_command.tokens[#after_command.tokens + 1] = token
      return {}
    end
    local carried = {}
    for _, held in ipairs(after_command.tokens) do
      carried[#carried + 1] = retag(held, segment, token.tag)
    end
    after_command = nil
    local result = handle_token(token, normalized)
    local merged = carried
    local produced = result.tokens or {}
    for _, produced_token in ipairs(produced) do
      merged[#merged + 1] = produced_token
    end
    result.tokens = merged
    return result
  end

  return handle_token(token, normalized)
end

local function flush()
  drop_punctuation_segment = nil
  local released = {}
  if candidate ~= nil then
    for _, held in ipairs(candidate.tokens) do
      released[#released + 1] = held
    end
    candidate = nil
  end
  if after_command ~= nil then
    if #after_command.tokens == 0 then
      after_command = nil
    else
      after_command.flushes = after_command.flushes + 1
      if after_command.flushes >= 2 then
        for _, held in ipairs(after_command.tokens) do
          released[#released + 1] = held
        end
        after_command = nil
      end
    end
  end
  if #released == 0 then
    return {}
  end
  return { tokens = released }
end

local function validate(cfg)
  local raw = cfg and cfg.commands or nil
  parse_config(raw)
end

return {
  validate = validate,
  feed = feed,
  flush = flush,
}
