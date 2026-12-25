# Network clock

Sets the clock with SNTP from `ptbtime1.ptb.de:123` (its only network grant)
and says where the time comes from (`TimeSync`). Asks when the machine gets
online and hourly; without an answer after 2 s, doubling to 300 s.

An answer is refused if it is not to this question, its server is not
synchronised, its time is outside 2026–2100, or it would move a plausible clock
by more than 24 h. SNTP is not authenticated: whoever controls the path can
move the clock within these limits.
