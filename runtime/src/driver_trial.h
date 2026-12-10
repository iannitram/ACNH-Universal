/**
 * @file driver_trial.h
 * @brief Crash-safe boot trial state machine for custom Android Turnip/Vulkan GPU drivers.
 *
 * Marks a newly selected custom driver on trial until the first frame is presented, reverting automatically to `auto` if the driver crashes on startup (`tests/driver_trial_test.cpp`).
 */
#pragma once

#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <string>
#include <system_error>

namespace nx {

class DriverTrial {
public:
    static constexpr int kStarts = 2;

    explicit DriverTrial(std::filesystem::path file) : file_(std::move(file)) {
        std::ifstream f(file_, std::ios::binary);
        std::string n;
        if (std::getline(f, good_) && std::getline(f, trying_) && std::getline(f, n)) starts_ = std::atoi(n.c_str());
        else good_.clear(), trying_.clear();
        if (starts_ < 0 || starts_ > kStarts || trying_.empty()) trying_.clear(), starts_ = 0;
        notice_ = std::getline(f, n) && n == "1";
    }

    // The game starts with `driver`; `custom` is the custom driver there is now ("" for none). Returns the
    // video.gpu_driver value to use instead, or "" to go on with `driver`.
    std::string start(const std::string& driver, const std::string& custom) {
        if (driver == good_) {
            if (!trying_.empty()) trying_.clear(), starts_ = 0, notice_ = false, save();
            return "";
        }
        if (driver != trying_) trying_ = driver, starts_ = 0, notice_ = false;  // the player's own change
        if (starts_ >= kStarts) {
            const std::string to = fallback(custom);
            if (to == driver) return "";  // nothing else to try
            const DriverTrial before = *this;
            trying_ = to == good_ ? "" : to;
            counted_ = !trying_.empty();  // this start is the first of "auto"'s
            starts_ = counted_;
            notice_ = true;
            if (save()) return value(to);
            *this = before;  // the count may be an old one, from before it could no longer be written
            return "";
        }
        starts_++;
        counted_ = true;
        save();
        return "";
    }
    // This start says nothing about the driver (the player left before the trial ended): the trial goes on with the
    // next one.
    void left() {
        left_ = true;
        if (counted_) counted_ = false, starts_--, save();
    }
    // The game ran for a while with the driver; also in a start that wasn't counted (nothing else to try, or a change
    // that couldn't be written).
    void worked() {
        if (left_ || trying_.empty()) return;
        good_ = trying_, trying_.clear(), starts_ = 0, counted_ = false;
        save();
    }
    bool on_trial() const { return !trying_.empty(); }
    // The driver was changed, and the player wasn't told yet (the game may have ended again before its first picture).
    bool notice() const { return notice_; }
    void notice_shown() {
        if (notice_) notice_ = false, save();
    }

private:
    std::filesystem::path file_;
    std::string good_, trying_;
    int starts_ = 0;
    bool counted_ = false;  // this start is one of them
    bool left_ = false;
    bool notice_ = false;

    static std::string value(const std::string& driver) { return driver.substr(0, driver.find(':')); }
    std::string fallback(const std::string& custom) const {
        // a custom driver that worked, only while its file is still the same
        if (good_.empty() || (value(good_) == "custom" && good_ != custom)) return "auto";
        return good_;
    }
    bool save() const {
        std::filesystem::path tmp = file_;
        tmp += ".tmp";
        std::error_code ec;
        {
            std::ofstream f(tmp, std::ios::binary | std::ios::trunc);
            f << good_ << '\n' << trying_ << '\n' << starts_ << '\n' << notice_ << '\n';
            f.close();
            if (!f) {
                std::filesystem::remove(tmp, ec);
                return false;
            }
        }
        std::filesystem::rename(tmp, file_, ec);
        return !ec;
    }
};

}  // namespace nx
