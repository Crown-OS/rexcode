local M = {}

export type Metrics = { radius: number, inset: number, pad: number, control: number, gap: number, group: number, blur: number }

local function n(token: string, fallback: number): number
	return (ui.theme.get(token) :: number?) or fallback
end

function M.metrics(): Metrics
	return {
		radius = n("rexcode.island.radius", 12),
		inset = n("rexcode.island.inset", 6),
		pad = n("rexcode.island.pad", 4),
		control = n("rexcode.island.control", 24),
		gap = n("rexcode.island.gap", 2),
		group = n("rexcode.island.group", 8),
		blur = n("rexcode.island.blur", 20),
	}
end

function M.thickness(): number
	local m = M.metrics()
	return m.control + m.pad * 2
end

function M.glass(props: { [any]: any }): { [any]: any }
	props.rounded = "$rexcode.island.radius"
	props.bg = "$rexcode.island.tint"
	props.backdrop_blur = "$rexcode.island.blur"
	props.shadow = "$rexcode.island.shadow"
	return props
end

return M
