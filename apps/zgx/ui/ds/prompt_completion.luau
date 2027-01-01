local M = {}

-- Keep only the end of the latest reply. A pending user turn invalidates it.
function M.result(messages: any): string?
	for i = messages:len(), 1, -1 do
		local row = messages:at(i)
		if not row or row.role == "user" then
			return nil
		end
		if row.role == "assistant" then
			if row.streaming or type(row.text) ~= "string" then
				return nil
			end
			return string.sub(row.text, -16384)
		end
	end
	return nil
end

-- Prefer a matching phrase over a single word. Preserve the typed prefix exactly.
local word = "[%w_./%-\128-\255]"
function M.match(reply: string, draft: string): (string?, string?)
	local last = string.match(draft, word .. "+$")
	if not last or #last < 2 or string.find(draft, "[@$]%S*$") or string.sub(last, 1, 1) == "/" then
		return nil, nil
	end
	local lower = string.lower(reply)
	local start = #draft - #last + 1
	for _ = 1, 3 do
		local before = string.match(string.sub(draft, 1, start - 1), word .. "+ $")
		if not before then
			break
		end
		start -= #before
	end
	while start <= #draft do
		local prefix = string.sub(draft, start)
		local query = string.lower(prefix)
		local pos, best = 1, nil
		while true do
			local a, b = string.find(lower, query, pos, true)
			if not a or not b then
				break
			end
			pos = b + 1
			if a > 1 and string.match(string.sub(reply, a - 1, a - 1), word) then
				continue
			end
			local rest = string.sub(reply, b + 1, b + 97)
			local suffix = string.match(rest, "^" .. word .. "*") or ""
			if prefix ~= last then
				for _ = 1, 2 do
					if string.sub(suffix, -1) == "." then
						break
					end
					local more = string.match(string.sub(rest, #suffix + 1), "^ " .. word .. "+")
					if not more then
						break
					end
					suffix ..= more
				end
			end
			suffix = string.gsub(suffix, "%.+$", "")
			if #suffix > 0 and #suffix <= 96 then
				best = suffix
			end
		end
		if best then
			return prefix .. best, best
		end
		local space = string.find(draft, " ", start, true)
		if not space then
			break
		end
		start = space + 1
	end
	return nil, nil
end

return M
