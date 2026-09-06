CREATE TABLE IF NOT EXISTS sim (
	iccid TEXT PRIMARY KEY,
	operator_name TEXT,
	slot INTEGER,
	active INTEGER
);

CREATE TABLE IF NOT EXISTS daily_usage (
	iccid TEXT NOT NULL,
	date TEXT NOT NULL,
	usage INTEGER NOT NULL DEFAULT 0,

	PRIMARY KEY (iccid, date),
	FOREIGN KEY (iccid) REFERENCES sim(iccid)
);

CREATE TABLE IF NOT EXISTS sim_settings (
	iccid TEXT PRIMARY KEY,

	data_limit_enabled INTEGER NOT NULL DEFAULT 0,
	disable_mobile_data_on_limit INTEGER NOT NULL DEFAULT 0,
	threshold_notified INTEGER NOT NULL DEFAULT 0,
	limit_notified INTEGER NOT NULL DEFAULT 0,

	usage_period_start_date TEXT NOT NULL,
	usage_period_end_date   TEXT NOT NULL,

	data_limit_bytes INTEGER NOT NULL,

	usage_alert_threshold_bytes INTEGER NOT NULL,

	FOREIGN KEY (iccid) REFERENCES sim(iccid)
);
