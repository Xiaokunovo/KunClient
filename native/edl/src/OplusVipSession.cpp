#include "edl/OplusVipSession.h"

#include <algorithm>
#include <regex>
#include <unordered_map>
#include <cstring>
#include <iostream>

namespace swt::edl {
namespace {

bool containsAny(const QString& value, std::initializer_list<const char*> needles)
{
    for (const char* needle : needles) {
        if (value.contains(needle, Qt::CaseInsensitive)) return true;
    }
    return false;
}

struct ProgrammerCandidate {
    QString path;
    QString directory;
    int64_t size = 0;
    int score = 0;
};

int numberedProgrammerPriority(const QString& stem)
{
    static const std::regex suffix(
        "(?:devprg)?programmer(\\d+)$",
        std::regex::icase);
    std::smatch match;
    if (!std::regex_search(stem.toStdString(), match, suffix)) return 0;
    bool ok = false;
    int number = 0;
    try { number = std::stoi(match[1].str()); ok = true; } catch (...) {}
    return ok ? std::max(1, 100 - number) : 0;
}

bool betterPath(int score, const QString& path, int currentScore,
                const QString& currentPath)
{
    return score > currentScore ||
           (score == currentScore &&
            (currentPath.isEmpty() ||
             path.compare(currentPath, Qt::CaseInsensitive) < 0));
}

bool isStandaloneSignatureArtifact(const QString& stem)
{
    return stem == QStringLiteral("sig") || stem.startsWith(QStringLiteral("sig_")) ||
           stem.startsWith(QStringLiteral("sign")) ||
           stem.startsWith(QStringLiteral("signature"));
}

} // namespace

bool OplusVipSession::discoverPackage(const QString& directory, StorageType storage,
                                      OplusVipPackage* package, std::string* error,
                                      bool recursive,
                                      const QString& preferredProgrammerPath)
{
    if (!package) return false;
    std::string rootStr = QDir::fromNativeSeparators(directory).toStdString();
    if (!std::filesystem::exists(rootStr) || !std::filesystem::is_directory(rootStr)) {
        if (error) *error = "VIP 包目录不存在：" + rootStr;
        return false;
    }

    // Common packages keep all three components together. Resolve that layout
    // before walking a potentially huge firmware tree on the GUI thread.
    if (recursive) {
        OplusVipPackage directPackage;
        std::string directError;
        if (discoverPackage(QString(rootStr), storage, &directPackage, &directError,
                            false, preferredProgrammerPath)) {
            *package = directPackage;
            return true;
        }
    }

    QString programmer;
    QString digest;
    QString signature;
    std::vector<ProgrammerCandidate> discoveredProgrammers;
    int programmerScore = -1;
    int digestScore = -1;
    int signatureScore = -1;

    const QString preferredPath = QFileInfo(preferredProgrammerPath).absoluteFilePath();

    auto considerFile = [&](const std::filesystem::directory_entry& entry) {
        QString stem = QString(entry.path().stem().string()).toLower();
        QString suffix = QString(entry.path().extension().string()).mid(1).toLower();

        if (suffix == "elf" || suffix == "melf" || suffix == "mbn" || suffix == "bin") {
            int score = 0;
            if (stem.contains("devprg")) score += 180;
            if (stem.contains("programmer")) score += 160;
            if (stem.contains("prog")) score += 120;
            if (stem.contains("firehose")) score += 100;
            if (stem.contains("ddr")) score += 30;
            if (storage == StorageType::Ufs && stem.contains("ufs")) score += 50;
            if (storage == StorageType::Emmc && stem.contains("emmc")) score += 50;
            if (suffix == "elf") score += 20;
            if (suffix == "melf") score += 30;
            score += numberedProgrammerPriority(stem);
            if (!preferredProgrammerPath.isEmpty()) {
                QString absolute = QString(std::filesystem::absolute(entry.path()).string());
                if (absolute.compare(preferredPath, Qt::CaseInsensitive) == 0) {
                    score += 1000;
                }
            }
            if (!containsAny(stem, {"digest", "design", "signature"}) &&
                !isStandaloneSignatureArtifact(stem) && score > 0) {
                discoveredProgrammers.push_back({QString(entry.path().string()),
                                                 QString(entry.path().parent_path().string()),
                                                 (int64_t)entry.file_size(), score});
                if (betterPath(score, QString(entry.path().string()), programmerScore, programmer)) {
                    programmer = QString(entry.path().string());
                    programmerScore = score;
                }
            }
        }

        int currentDigestScore = -1;
        if (stem.contains("digest")) currentDigestScore = 220;
        else if (stem.contains("design")) currentDigestScore = 150;
        if (currentDigestScore >= 0) {
            if (stem == "digest") currentDigestScore += 100;
            else if (stem.startsWith("digest_")) currentDigestScore += 70;
            if (stem.contains("ufs") && storage == StorageType::Ufs) currentDigestScore += 30;
            if (stem.contains("emmc") && storage == StorageType::Emmc) currentDigestScore += 30;
            if (betterPath(currentDigestScore, QString(entry.path().string()), digestScore, digest)) {
                digest = QString(entry.path().string());
                digestScore = currentDigestScore;
            }
        }

        int currentSignatureScore = -1;
        if (stem.contains("signature")) currentSignatureScore = 240;
        else if (stem.contains("sign") &&
                 !containsAny(stem, {"digest", "design"})) currentSignatureScore = 180;
        else if (stem == "sig" || stem.startsWith("sig_") ||
                 stem.endsWith("_sig")) currentSignatureScore = 120;
        if (stem == "sign") currentSignatureScore += 100;
        else if (stem.startsWith("sign_")) currentSignatureScore += 70;
        if (currentSignatureScore >= 0 &&
            betterPath(currentSignatureScore, QString(entry.path().string()), signatureScore, signature)) {
            signature = QString(entry.path().string());
            signatureScore = currentSignatureScore;
        }
    };

    if (recursive) {
        for (auto& entry : std::filesystem::recursive_directory_iterator(rootStr)) {
            if (!entry.is_regular_file()) continue;
            considerFile(entry);
        }
    } else {
        for (auto& entry : std::filesystem::directory_iterator(rootStr)) {
            if (!entry.is_regular_file()) continue;
            considerFile(entry);
        }
    }

    if (programmerScore <= 0 || digest.isEmpty() || signature.isEmpty()) {
        if (error) {
            *error = "目录需包含 Programmer、Digest 与 Sign 文件，当前识别：" +
                     (programmer.isEmpty() ? std::string("无") : QFileInfo(programmer).fileName().toStdString()) +
                     " / " +
                     (digest.isEmpty() ? std::string("无") : QFileInfo(digest).fileName().toStdString()) +
                     " / " +
                     (signature.isEmpty() ? std::string("无") : QFileInfo(signature).fileName().toStdString());
        }
        return false;
    }

    package->enabled = true;
    package->packageDirectory = QString(rootStr);
    package->programmerPath = programmer;
    package->programmerCandidates.clear();
    const QFileInfo preferred(programmer);
    std::sort(discoveredProgrammers.begin(), discoveredProgrammers.end(),
              [](const ProgrammerCandidate& left, const ProgrammerCandidate& right) {
                  if (left.score != right.score) return left.score > right.score;
                  return left.path.compare(right.path, Qt::CaseInsensitive) < 0;
              });
    // Only equal-size files beside the preferred image are considered automatic
    // certificate alternatives. Different-size Programmer3/4 builds may require
    // a different Digest/Sign pair and remain available for explicit selection.
    for (const ProgrammerCandidate& candidate : discoveredProgrammers) {
        if (candidate.directory.compare(preferred.absolutePath(), Qt::CaseInsensitive) == 0 &&
            candidate.size == preferred.size()) {
            package->programmerCandidates.push_back(candidate.path);
        }
    }
    if (std::find(package->programmerCandidates.begin(), package->programmerCandidates.end(), programmer)
            == package->programmerCandidates.end()) {
        package->programmerCandidates.insert(package->programmerCandidates.begin(), programmer);
    }
    package->digestPath = digest;
    package->signaturePath = signature;
    return true;
}

} // namespace swt::edl
