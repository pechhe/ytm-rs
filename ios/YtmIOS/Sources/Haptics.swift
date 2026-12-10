import UIKit

/// Crisp, tactile haptic feedback across Peach Music on iOS.
@MainActor
enum Haptics {
    private static let light = UIImpactFeedbackGenerator(style: .light)
    private static let mediumGen = UIImpactFeedbackGenerator(style: .medium)
    private static let heavyGen = UIImpactFeedbackGenerator(style: .heavy)
    private static let softGen = UIImpactFeedbackGenerator(style: .soft)
    private static let selectionGen = UISelectionFeedbackGenerator()
    private static let notifyGen = UINotificationFeedbackGenerator()

    static func tap() {
        light.impactOccurred()
        light.prepare()
    }

    static func soft() {
        softGen.impactOccurred()
        softGen.prepare()
    }

    static func medium() {
        mediumGen.impactOccurred()
        mediumGen.prepare()
    }

    static func heavy() {
        heavyGen.impactOccurred()
        heavyGen.prepare()
    }

    static func selection() {
        selectionGen.selectionChanged()
        selectionGen.prepare()
    }

    static func success() {
        notifyGen.notificationOccurred(.success)
        notifyGen.prepare()
    }

    static func warning() {
        notifyGen.notificationOccurred(.warning)
        notifyGen.prepare()
    }
}
