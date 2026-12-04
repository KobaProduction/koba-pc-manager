#pragma once
#include <array>
#include <optional>
#include <string>
#include <string_view>

namespace manager::application {
using ReleaseVersion = std::array<unsigned, 3>;
std::optional<ReleaseVersion> release_version(std::string_view text);
// Current name first, then compatibility names in order of preference.
std::array<std::string, 3> package_asset_names(const ReleaseVersion &version, std::string_view target);
} // namespace manager::application
