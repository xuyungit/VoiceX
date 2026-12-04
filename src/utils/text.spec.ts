import { trimCaptionPunctuation } from './text'

export function checkCaptionPunctuation() {
    const examples = [
        ['  说明（补充）。  ', '说明（补充）'],
        ['See [section 2].', 'See [section 2]'],
        ['《三体》；', '《三体》'],
        ['他说：“见过。”', '他说：“见过”'],
        ['他说：“第一条。', '他说：“第一条'],
        ['还有第二条。”', '还有第二条”'],
        ['他说：「真的？」', '他说：「真的？」'],
        ['这是结尾……', '这是结尾……'],
    ]
    for (const [text, expected] of examples) {
        const actual = trimCaptionPunctuation(text)
        if (actual !== expected) {
            throw new Error(`${JSON.stringify(text)} yielded ${JSON.stringify(actual)}, expected ${JSON.stringify(expected)}`)
        }
    }
}
