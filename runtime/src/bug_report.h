/**
 * @file bug_report.h
 * @brief Diagnostic bundle generator packaging current/previous session logs, sanitized `config.ini`, and hardware summary.
 *
 * Produces a single shareable `.zip` (or folder fallback) from the About settings tab without including game assets or personal tokens.
 */
#pragma once

#include <string>

namespace nx {

std::string log_file_path();        // loader/: this session's log file (nx-<date>-<time>-<pid>.log beside NX_LOG's nx.log)
std::string prev_log_file_path();   // loader/: the run log before this one, empty when there is none
bool previous_session_failed();     // the previous session's log has a CRASH, FATAL or hang line
// Writes the report; returns the .zip's path (or the folder's when zipping failed), empty with `error` set on failure.
std::string write_bug_report(std::string& error);
// NX_REPORT=1: write a report (this run's log is then just this; the previous run's, the one to report, is kept as
// nx-previous.log), print where, and return true for main to exit: for a game that crashes before its settings screen.
bool report_mode();

}  // namespace nx
