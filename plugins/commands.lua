local vb = require("sttpipe")

local config = vb.config

local DEFAULT_GUARD = "vex"
local DEFAULT_PHRASES = {
  marker = { "mark", "marker" },
  paragraph = { "blank", "paragraph", "para" },
  prose = { "norm", "text", "prose", "pros" },
  comment = { "note", "comment" },
  thought = { "thought", "think" },
  bullet = { "bullet", "bullets" },
  numbered = { "numbered" },
  quote = { "quote", "quotation" },
  heading = { "heading", "header" },
  delete_word = { "scratch that", "delete last word", "delete word" },
  delete_word2 = { "delete last two words", "delete two words" },
  delete_word3 = { "delete last three words", "delete three words" },
  delete_sentence = { "delete last sentence", "delete sentence" },
  delete_sentence2 = { "delete last two sentences", "delete two sentences" },
  delete_sentence3 = { "delete last three sentences", "delete three sentences" },
  delete_char = { "delete last character", "delete character" },
  delete_paragraph = { "delete last paragraph", "delete paragraph", "drop paragraph" },
  delete_segment = { "delete last segment", "delete segment", "delete last utterance" },
  delete_all = { "delete everything", "clear draft", "clear everything", "erase draft", "wipe draft" },
  accept_draft = { "send it", "send draft", "accept draft" },
  discard_draft = { "discard draft", "drop draft" },
  undo_draft = { "undo last", "undo draft" },
}

local ALLOWED_PHRASE_KEYS = {
  marker = true,
  paragraph = true,
  prose = true,
  comment = true,
  thought = true,
  bullet = true,
  numbered = true,
  quote = true,
  heading = true,
  delete_word = true,
  delete_word2 = true,
  delete_word3 = true,
  delete_sentence = true,
  delete_sentence2 = true,
  delete_sentence3 = true,
  delete_char = true,
  delete_paragraph = true,
  delete_segment = true,
  delete_all = true,
  accept_draft = true,
  discard_draft = true,
  undo_draft = true,
}

local BLOCK_COMMANDS = {
  bullet = true,
  numbered = true,
  quote = true,
  heading = true,
}

local DRAFT_COMMANDS = {
  delete_word = { command = "draft.delete_word" },
  delete_word2 = { command = "draft.delete_word", args = { count = "2" } },
  delete_word3 = { command = "draft.delete_word", args = { count = "3" } },
  delete_sentence = { command = "draft.delete_sentence" },
  delete_sentence2 = { command = "draft.delete_sentence", args = { count = "2" } },
  delete_sentence3 = { command = "draft.delete_sentence", args = { count = "3" } },
  delete_char = { command = "draft.delete_char" },
  delete_paragraph = { command = "draft.delete_paragraph" },
  delete_segment = { command = "draft.delete_segment" },
  delete_all = { command = "draft.delete_all" },
  accept_draft = { command = "draft.accept" },
  discard_draft = { command = "draft.discard" },
  undo_draft = { command = "draft.undo" },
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
    return { op = "command", name = "end-paragraph", args = {} }
  end
  if BLOCK_COMMANDS[command] then
    return { op = "command", name = command, args = {} }
  end
  local draft = DRAFT_COMMANDS[command]
  if draft ~= nil then
    return { op = "command", name = draft.command, args = draft.args or {} }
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
      or BLOCK_COMMANDS[command] == true
      or (DRAFT_COMMANDS[command] == nil and command ~= token.tag)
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
    local carried = after_command.tokens
    after_command = nil
    local merged = {}
    local actions = {}
    local function process(entry, word)
      local result = handle_token(entry, word)
      for _, produced in ipairs(result.tokens or {}) do
        merged[#merged + 1] = produced
      end
      for _, action in ipairs(result.actions or {}) do
        actions[#actions + 1] = action
      end
    end
    for _, held in ipairs(carried) do
      local moved = retag(held, segment, token.tag)
      process(moved, normalize(moved.text))
    end
    process(token, normalized)
    local out = {}
    if #merged > 0 then
      out.tokens = merged
    end
    if #actions > 0 then
      out.actions = actions
    end
    return out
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
