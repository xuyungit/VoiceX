const PUNCTUATION = [
    '。', '？', '！', '，', '、', '；', '：', '“', '”', '‘', '’', '（', '）', '《', '》',
    '.', '?', '!', ',', ';', ':', '"', '\'', '(', ')', '[', ']', '{', '}',
]

// Keep expressive punctuation and paired marks in reading captions.
const LINE_ENDING_PUNCTUATION = new Set([
    '。', '，', '、', '；', '：',
    '.', ',', ';', ':',
])

/**
 * Trim sentence punctuation at the edge of a reading caption. The two
 * halves of a pair may appear in different captions, so keep both marks.
 */
export function trimCaptionPunctuation(text: string): string {
    let body = text.trim()
    let closingQuotes = ''
    while (body.length > 0) {
        const last = body.charAt(body.length - 1)
        // Trim punctuation just inside a closing curly quote as well.
        if (last === '”' || last === '’') {
            closingQuotes = last + closingQuotes
        } else if (!LINE_ENDING_PUNCTUATION.has(last)) {
            break
        }
        body = body.slice(0, -1).trimEnd()
    }

    return body + closingQuotes
}

/**
 * Trims trailing punctuation from a string.
 */
export function trimTrailingPunctuation(text: string): string {
    let result = text.trim()
    while (result.length > 0) {
        const lastChar = result.charAt(result.length - 1)
        if (PUNCTUATION.includes(lastChar)) {
            result = result.slice(0, -1).trim()
        } else {
            break
        }
    }
    return result
}
